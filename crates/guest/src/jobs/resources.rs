//! Bound capture and process-tree cleanup independently of tool cooperation.
use super::{GROUP, OUTPUT, STATE, counter};
use std::{
    fs,
    io::{self, Read},
    os::fd::AsRawFd,
    process::{Child, ExitStatus},
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Capture {
    bytes: Vec<u8>,
    truncated: bool,
}

impl Capture {
    // Read a bounded batch so a continuously writable pipe cannot starve
    // cancellation or the other output stream. All live pipes are nonblocking.
    fn batch(&mut self, pipe: &mut impl Read) -> io::Result<bool> {
        let mut buf = [0; 8192];
        for _ in 0..32 {
            let n = match pipe.read(&mut buf) {
                Ok(0) => return Ok(false),
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            self.bytes.extend_from_slice(&buf[..n]);
            if self.bytes.len() > OUTPUT {
                self.truncated = true;
                self.bytes.drain(OUTPUT / 2..self.bytes.len() - OUTPUT / 2);
            }
        }
        Ok(true)
    }

    pub(super) fn finish(&mut self, pipe: &mut impl Read) -> io::Result<()> {
        // No live group members remain, only the final contents of each pipe.
        while self.batch(pipe)? {}
        Ok(())
    }

    pub(super) fn text(self, prefix: &str) -> (String, bool) {
        let text = format!("{prefix}{}", String::from_utf8_lossy(&self.bytes));
        if !self.truncated && text.len() <= OUTPUT {
            return (text, false);
        }
        const MARK: &str = "\n[... output truncated ...]\n";
        let half = (OUTPUT - MARK.len()) / 2;
        let left = text.floor_char_boundary(half);
        let right = text.ceil_char_boundary(text.len() - (OUTPUT - MARK.len() - half));
        (format!("{}{}{}", &text[..left], MARK, &text[right..]), true)
    }
}

// Wait for output or pipe closure without continuously waking the guest
// during quiet CPU work. Cancellation still needs a bounded check interval.
fn wait_output(fds: &mut [libc::pollfd; 2], remaining: Duration) -> io::Result<()> {
    let timeout = remaining.min(Duration::from_millis(12));
    // SAFETY: both entries are initialized and the child owns the live pipes.
    let n = unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout.as_millis() as i32) };
    if n < 0 {
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    } else {
        for p in fds {
            // HUP is level-triggered. Keep draining any remaining data in
            // batch(), but never spin polling a permanently closed writer.
            if p.revents & libc::POLLHUP != 0 {
                p.fd = -1;
            }
        }
    }
    Ok(())
}

pub(super) fn wait(
    child: &mut Child,
    out: &mut Capture,
    err: &mut Capture,
    start: Instant,
    budget: Duration,
) -> io::Result<&'static str> {
    let mut pipes = [
        child.stdout.as_ref().unwrap().as_raw_fd(),
        child.stderr.as_ref().unwrap().as_raw_fd(),
    ]
    .map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    for pipe in &pipes {
        let fd = pipe.fd;
        // SAFETY: these are the live read ends of this invocation's pipes.
        if unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } == -1 {
            return Err(io::Error::last_os_error());
        }
    }
    while child.try_wait()?.is_none() {
        if STATE.lock().unwrap().as_ref().unwrap().cancel {
            return Ok("cancelled");
        }
        if start.elapsed() >= budget {
            return Ok("timeout");
        }
        let more = out.batch(child.stdout.as_mut().unwrap())?;
        let errors = err.batch(child.stderr.as_mut().unwrap())?;
        if !more && !errors {
            wait_output(&mut pipes, budget.saturating_sub(start.elapsed()))?;
        }
    }
    Ok("exited")
}

fn empty() -> io::Result<bool> {
    Ok(counter(&format!("{GROUP}/cgroup.events"), "populated")? == 0)
}

fn reap() -> io::Result<()> {
    loop {
        // SAFETY: called by PID 1 after waiting for the direct tool. Only
        // adopted descendants and the optional benchmark worker can remain.
        let pid = unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) };
        if pid == 0 {
            return Ok(());
        }
        if pid < 0 {
            let e = io::Error::last_os_error();
            match e.raw_os_error() {
                Some(libc::ECHILD) => return Ok(()),
                Some(libc::EINTR) => continue,
                _ => return Err(e),
            }
        }
    }
}

pub(super) fn ready() -> io::Result<()> {
    if !empty()? {
        fs::write(format!("{GROUP}/cgroup.kill"), "1")?;
        return Err(io::Error::other("previous tool group still draining"));
    }
    reap()
}

pub(super) fn collect(child: &mut Child) -> io::Result<ExitStatus> {
    let killed = fs::write(format!("{GROUP}/cgroup.kill"), "1");
    if killed.is_err() {
        let _ = child.kill();
    }
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        if let Some(status) = child.try_wait()?
            && empty()?
        {
            reap()?;
            killed?;
            return Ok(status);
        }
        if Instant::now() >= deadline {
            return Err(io::Error::other("tool group did not drain within 500 ms"));
        }
        thread::sleep(Duration::from_millis(2));
    }
}

pub(super) struct Pressure {
    oom: u64,
    pids: u64,
    full: bool,
}

impl Pressure {
    pub(super) fn read() -> io::Result<Self> {
        let mut disk = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: statvfs initializes disk on success and /work is a C string.
        let disk = unsafe {
            if libc::statvfs(c"/work".as_ptr(), disk.as_mut_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            disk.assume_init()
        };
        Ok(Self {
            oom: counter(&format!("{GROUP}/memory.events"), "oom")?,
            pids: counter(&format!("{GROUP}/pids.events"), "max")?,
            full: disk.f_bavail == 0 || disk.f_favail == 0,
        })
    }

    pub(super) fn diagnosis(&self, after: Self) -> &'static str {
        if after.oom > self.oom {
            "PageRoost: guest memory limit reached (1400 MiB)\n"
        } else if after.pids > self.pids {
            "PageRoost: guest PID limit reached (32 tasks)\n"
        } else if after.full {
            "PageRoost: workspace out of blocks or inodes\n"
        } else {
            ""
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_writer_does_not_mask_the_other_pipe() {
        use std::io::Write;
        let (reader, writer) = std::io::pipe().unwrap();
        let (other, mut live) = std::io::pipe().unwrap();
        drop(writer);
        let mut pipes = [reader.as_raw_fd(), other.as_raw_fd()].map(|fd| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        });
        wait_output(&mut pipes, Duration::ZERO).unwrap();
        assert_eq!(pipes[0].fd, -1);
        live.write_all(b"ready").unwrap();
        wait_output(&mut pipes, Duration::ZERO).unwrap();
        assert_ne!(pipes[1].revents & libc::POLLIN, 0);
    }

    #[test]
    fn bounded_capture_survives_binary_output_and_keeps_a_diagnostic() {
        let mut pipe = &vec![0xff; OUTPUT * 100][..];
        let mut capture = Capture::default();
        assert!(capture.batch(&mut pipe).unwrap());
        assert!(!pipe.is_empty());
        capture.finish(&mut pipe).unwrap();
        assert!(pipe.is_empty());
        let (text, truncated) = capture.text("disk full\n");
        assert!(text.starts_with("disk full\n") && truncated);
        assert!(text.len() <= OUTPUT);
    }

    #[test]
    fn keeps_utf8_failure_tail_across_many_batches() {
        let bytes = format!("start{}last error 🦀", "界".repeat(120_000));
        let mut capture = Capture::default();
        capture.finish(&mut bytes.as_bytes()).unwrap();
        let (text, cut) = capture.text("hint\n");
        assert!(cut && text.len() <= OUTPUT && text.starts_with("hint\nstart"));
        assert!(text.contains("output truncated") && text.ends_with("last error 🦀"));
        assert!(!text.contains('�'));
    }

    #[test]
    fn exact_boundary_is_not_truncation() {
        let mut capture = Capture::default();
        capture.finish(&mut &[b'x'; OUTPUT][..]).unwrap();
        let (text, truncated) = capture.text("");
        assert_eq!(text.len(), OUTPUT);
        assert!(!truncated);
    }

    #[test]
    fn previous_failures_do_not_poison_the_next_result() {
        let sample = |oom, pids, full| Pressure { oom, pids, full };
        let before = sample(1, 3, false);
        assert_eq!(before.diagnosis(sample(1, 3, false)), "");
        assert!(before.diagnosis(sample(2, 3, false)).contains("memory"));
        assert!(before.diagnosis(sample(1, 4, false)).contains("PID"));
        assert!(before.diagnosis(sample(1, 3, true)).contains("workspace"));
    }
}
