use anyhow::{Context, Result, ensure};
use pr_protocol::{Op, PORT, Reply, Request, VERSION, receive, send};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    time::Duration,
};

fn socket(path: &Path) -> Result<UnixStream> {
    let s = UnixStream::connect(path).with_context(|| format!("connect {}", path.display()))?;
    let timeout = Some(Duration::from_secs(2));
    s.set_read_timeout(timeout)?;
    s.set_write_timeout(timeout)?;
    Ok(s)
}
fn exchange(root: &Path, method: &str, route: &str, data: &[u8], status: &str) -> Result<Vec<u8>> {
    let mut s = socket(&root.join("api.sock"))?;
    if route.starts_with("/snapshot/") {
        s.set_read_timeout(Some(Duration::from_secs(30)))?;
    }
    let mut frame = Vec::with_capacity(data.len() + 128);
    write!(
        frame,
        "{method} {route} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        data.len()
    )?;
    frame.extend_from_slice(data);
    s.write_all(&frame)?;
    let mut response = Vec::new();
    let mut chunk = [0; 2048];
    while !response.windows(4).any(|p| p == b"\r\n\r\n") {
        let n = s.read(&mut chunk)?;
        ensure!(
            n != 0 && response.len() + n <= 16384,
            "bad response to {route}"
        );
        response.extend_from_slice(&chunk[..n]);
    }
    let msg = String::from_utf8_lossy(&response);
    ensure!(
        msg.split_whitespace().nth(1) == Some(status),
        "{route}: {msg}"
    );
    let offset = response.windows(4).position(|p| p == b"\r\n\r\n").unwrap() + 4;
    let length = msg
        .lines()
        .take_while(|l| !l.is_empty())
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .map(|(_, v)| v.trim().parse::<usize>())
        .transpose()?
        .unwrap_or(0);
    ensure!(
        length <= 16384 && response.len() <= offset + length,
        "invalid API body"
    );
    let n = response.len();
    response.resize(offset + length, 0);
    s.read_exact(&mut response[n..])?;
    Ok(response.split_off(offset))
}
fn api(root: &Path, method: &str, route: &str, data: &[u8], status: &str) -> Result<()> {
    exchange(root, method, route, data, status).map(drop)
}
#[derive(serde::Deserialize, Debug, Clone, Copy, Default)]
pub struct Stats {
    pub target_mib: u64,
    pub actual_mib: u64,
}
pub fn stats(root: &Path) -> Result<Stats> {
    Ok(serde_json::from_slice(&exchange(
        root,
        "GET",
        "/balloon/statistics",
        &[],
        "200",
    )?)?)
}
pub fn patch(root: &Path, mib: u64) -> Result<()> {
    api(
        root,
        "PATCH",
        "/balloon",
        &serde_json::to_vec(&json!({"amount_mib":mib}))?,
        "204",
    )
}
pub fn ready(root: &Path) -> Result<()> {
    api(root, "GET", "/", &[], "200")
}

pub fn paused(root: &Path) -> Result<bool> {
    let info: Value = serde_json::from_slice(&exchange(root, "GET", "/", &[], "200")?)?;
    match info["state"].as_str() {
        Some("Paused") => Ok(true),
        Some("Running") => Ok(false),
        _ => anyhow::bail!("unexpected Firecracker state"),
    }
}

pub fn pause(root: &Path, paused: bool) -> Result<()> {
    let state = if paused { "Paused" } else { "Resumed" };
    api(
        root,
        "PATCH",
        "/vm",
        &serde_json::to_vec(&json!({"state":state}))?,
        "204",
    )
}
fn put(root: &Path, route: &str, body: Value) -> Result<()> {
    api(root, "PUT", route, &serde_json::to_vec(&body)?, "204")
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Mode {
    Stock,
    Passive,
    Reporting,
}
pub fn snapshot(root: &Path) -> Result<()> {
    put(
        root,
        "/snapshot/create",
        json!({"snapshot_type":"Diff","snapshot_path":"/save-state","mem_file_path":"/save-memory","sync_snapshot_files":true}),
    )
}

pub fn restore(root: &Path) -> Result<()> {
    put(
        root,
        "/snapshot/load",
        json!({"snapshot_path":"/state","mem_backend":{"backend_type":"File","backend_path":"/memory"},"track_dirty_pages":true,"resume_vm":true}),
    )
}

pub fn configure(root: &Path, cid: u32, mode: Mode, track: bool) -> Result<()> {
    put(
        root,
        "/machine-config",
        json!({"vcpu_count":1,"mem_size_mib":2048,"smt":false,"track_dirty_pages":track}),
    )?;
    put(
        root,
        "/boot-source",
        json!({"kernel_image_path":"/vmlinux","boot_args":"console=ttyS0 root=/dev/vda ro init=/sbin/pr-init reboot=k panic=1 pci=off random.trust_cpu=on"}),
    )?;
    for (name, is_root) in [("rootfs", true), ("work", false)] {
        put(
            root,
            &format!("/drives/{name}"),
            json!({"drive_id":name,"path_on_host":format!("/{name}.ext4"),"is_root_device":is_root,"is_read_only":is_root}),
        )?;
    }
    if mode != Mode::Stock {
        put(
            root,
            "/balloon",
            json!({"amount_mib":0,"deflate_on_oom":true,"stats_polling_interval_s":1,"free_page_reporting":mode==Mode::Reporting}),
        )?;
    }
    put(
        root,
        "/vsock",
        json!({"guest_cid":cid,"uds_path":"/vsock.sock"}),
    )?;
    put(root, "/actions", json!({"action_type":"InstanceStart"}))
}

fn bridge(root: &Path) -> Result<UnixStream> {
    let mut stream = socket(&root.join("vsock.sock"))?;
    stream.write_all(format!("CONNECT {PORT}\n").as_bytes())?;
    let mut buf = Vec::new();
    loop {
        let mut byte = [0];
        stream.read_exact(&mut byte)?;
        if byte[0] == b'\n' {
            break;
        }
        ensure!(buf.len() < 64, "oversized vsock response");
        buf.push(byte[0]);
    }
    let ack = std::str::from_utf8(&buf)?;
    ack.strip_prefix("OK ")
        .context("vsock CONNECT failed")?
        .parse::<u32>()?;
    Ok(stream)
}
pub fn job(
    root: &Path,
    boot_id: &str,
    action: pr_protocol::Action,
) -> Result<pr_protocol::Outcome> {
    if matches!(action, pr_protocol::Action::Status) {
        return read_only_retry(|| {
            dispatch(&mut bridge(root)?, boot_id, pr_protocol::Action::Status)
        });
    }
    supervised_job(root, boot_id, action, |_, _| Ok(()))
}

fn disconnected(error: &anyhow::Error) -> bool {
    error.downcast_ref::<std::io::Error>().is_some_and(|e| {
        matches!(
            e.kind(),
            std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::UnexpectedEof
        )
    })
}

// Only a read-only operation can safely reopen a bridge after a lost reply.
// Protocol errors, stale generations and timeouts always reach the caller.
fn read_only_retry<T>(mut request: impl FnMut() -> Result<T>) -> Result<T> {
    let start = std::time::Instant::now();
    for delay in [5, 20, 80] {
        let pause = Duration::from_millis(delay);
        match request() {
            Err(error)
                if disconnected(&error)
                    && start.elapsed() + pause <= Duration::from_millis(150) =>
            {
                eprintln!("Retrying read-only vsock request in {delay} ms ({error:#})");
                std::thread::sleep(pause);
            }
            result => return result,
        }
    }
    request()
}

pub fn supervised_job(
    root: &Path,
    boot_id: &str,
    action: pr_protocol::Action,
    mut on_retry: impl FnMut(u64, &anyhow::Error) -> Result<()>,
) -> Result<pr_protocol::Outcome> {
    // Reconnect only during CONNECT. Once we write a job, even an EOF leaves
    // its execution status unknown and must be returned to the supervisor.
    let begin = std::time::Instant::now();
    let mut connection = bridge(root);
    for delay in [5, 20, 80] {
        let Err(error) = &connection else { break };
        let transient = disconnected(error);
        let pause = Duration::from_millis(delay);
        if !transient || begin.elapsed() + pause > Duration::from_millis(150) {
            break;
        }
        on_retry(delay, error)?;
        std::thread::sleep(pause);
        connection = bridge(root);
    }
    let mut stream = connection.context(BeforeSend)?;
    dispatch(&mut stream, boot_id, action)
}

#[derive(Debug)]
pub(crate) struct BeforeSend;

impl std::fmt::Display for BeforeSend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("before sending job")
    }
}

fn dispatch(
    stream: &mut UnixStream,
    boot_id: &str,
    action: pr_protocol::Action,
) -> Result<pr_protocol::Outcome> {
    let expected = match action {
        pr_protocol::Action::Exec { id, .. }
        | pr_protocol::Action::Workspace {
            request: pr_protocol::Workspace::Edit { id, .. },
        } => Some(id),
        _ => None,
    };
    let budget = match action {
        pr_protocol::Action::Exec { timeout_ms, .. } => {
            timeout_ms.clamp(10_000, pr_protocol::MAX_TOOL_MS)
        }
        _ => 10_000,
    };
    stream
        .set_read_timeout(Some(Duration::from_millis(u64::from(budget) + 3000)))
        .context(BeforeSend)?;
    let mut frame = Vec::new();
    send(
        &mut frame,
        &pr_protocol::Job {
            version: VERSION,
            boot_id: boot_id.into(),
            action,
        },
    )
    .context(BeforeSend)?;
    stream.write_all(&frame).context("sending guest request")?;
    let out: pr_protocol::Outcome = receive(stream).context("receiving guest result")?;
    ensure!(out.boot_id == boot_id, "wrong guest generation");
    if let Some(id) = expected {
        ensure!(out.id == id, "wrong execution response");
    }
    Ok(out)
}

#[cfg(test)]
#[test]
fn retry_handshakes_but_never_replay_an_acknowledged_request() {
    use std::{fs, os::unix::net::UnixListener};
    let path = std::env::temp_dir().join(format!("pr-connect-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let listener = UnixListener::bind(path.join("vsock.sock")).unwrap();
    let peer = std::thread::spawn(move || {
        for i in 0..3 {
            let (mut socket, _) = listener.accept().unwrap();
            let mut hello = [0; 13];
            socket.read_exact(&mut hello).unwrap();
            assert_eq!(&hello, b"CONNECT 5000\n");
            if i == 2 {
                socket.write_all(b"OK 19\n").unwrap();
                let frame: pr_protocol::Job = receive(&mut socket).unwrap();
                assert_eq!(frame.action, pr_protocol::Action::WaitEnd { epoch: 7 });
                // Drop the reply. Another connection would indicate a replay.
            }
        }
        listener
    });
    let mut retries = Vec::new();
    let err = supervised_job(
        &path,
        "boot",
        pr_protocol::Action::WaitEnd { epoch: 7 },
        |ms, _| {
            retries.push(ms);
            Ok(())
        },
    )
    .unwrap_err();
    assert_eq!(retries, [5, 20]);
    assert!(err.to_string().contains("receiving guest result"));
    let listener = peer.join().unwrap();
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    drop(listener);
    fs::remove_dir_all(path).unwrap();
}
pub fn request(root: &Path, op: Op) -> Result<Reply> {
    control(&mut bridge(root)?, op)
}

// Policy heartbeats must observe every loss to invalidate idle time.
// Only the CLI's pre-dispatch identity read is retried here.
pub fn inspect_probe(root: &Path) -> Result<Reply> {
    read_only_retry(|| request(root, Op::Probe))
}

fn control(stream: &mut UnixStream, op: Op) -> Result<Reply> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut nonce = [0; 8];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut nonce)?;
    let nonce = u64::from_ne_bytes(nonce);
    let mut frame = Vec::new();
    send(
        &mut frame,
        &Request {
            version: VERSION,
            op,
            nonce,
        },
    )?;
    stream.write_all(&frame)?;
    let reply: Reply = receive(stream)?;
    ensure!(
        reply.version == VERSION && reply.nonce == nonce && reply.op == op,
        "invalid reply to {op:?}"
    );
    Ok(reply)
}

/// Only the serialized actor owns this stream. At most one response is
/// outstanding, and only nonce-checked read-only probes may reopen it.
#[derive(Default)]
pub struct Session {
    stream: Option<UnixStream>,
    pub generation: u64,
}

impl Session {
    pub fn probe(&mut self, root: &Path, hello: &Reply) -> Result<Reply> {
        let (mut stream, op) = match self.stream.take() {
            Some(stream) => (stream, Op::Probe),
            None => (bridge(root)?, Op::Session),
        };
        let reply = control(&mut stream, op)?;
        verify(&reply, &hello.image, &hello.profile, hello.reporting)?;
        ensure!(reply.boot_id == hello.boot_id, "stale session");
        if op == Op::Session {
            self.generation += 1;
        }
        self.stream = Some(stream);
        Ok(reply)
    }

    pub fn job(&mut self, boot: &str, action: pr_protocol::Action) -> Result<pr_protocol::Outcome> {
        let mut stream = self.stream.take().context("session not established")?;
        // A failed write or lost reply may mean the guest already ran the job.
        // Drop the stream and propagate the error, never retry or fall back.
        let reply = dispatch(&mut stream, boot, action)?;
        self.stream = Some(stream);
        Ok(reply)
    }

    pub fn shutdown(&mut self) -> Result<Reply> {
        let mut stream = self.stream.take().context("no session for shutdown")?;
        control(&mut stream, Op::Shutdown)
    }
}
pub fn verify(reply: &Reply, expected: &str, profile: &str, reporting: bool) -> Result<()> {
    ensure!(
        reply.pid == 1
            && reply.image == expected
            && reply.profile == profile
            && reply.kernel == "6.12.123-pageroost"
            && !reply.boot_id.is_empty()
            && reply.available_kib > 0
            && reply.root_readonly
            && reply.work_writable
            && reply.reporting == reporting
            && reply.memory_controller,
        "guest health or identity check failed: {reply:?}"
    );
    Ok(())
}

#[cfg(test)]
mod tests;
