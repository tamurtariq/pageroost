use pr_protocol::{CODING, Op, PORT, PROFILE, Reply, VERSION, Wire, receive, send};
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};
static LIVE: AtomicUsize = AtomicUsize::new(0);
static STOPPING: Mutex<bool> = Mutex::new(false);
use std::{
    ffi::CStr,
    fs::{self, File},
    io,
    os::fd::{AsRawFd, FromRawFd},
    ptr, thread,
    time::Duration,
};

fn checked(ret: i32) -> io::Result<i32> {
    if ret < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(ret)
    }
}
fn mount_flags(target: &CStr, lean: bool) -> libc::c_ulong {
    if lean && target == c"/work" {
        libc::MS_NOSUID | libc::MS_NOATIME
    } else {
        libc::MS_NOSUID
    }
}

#[test]
fn noatime_only_on_opted_in_workspace() {
    assert_eq!(mount_flags(c"/work", false), libc::MS_NOSUID);
    assert_eq!(mount_flags(c"/run", true), libc::MS_NOSUID);
    assert_eq!(
        mount_flags(c"/work", true),
        libc::MS_NOSUID | libc::MS_NOATIME
    );
}

fn mount(src: &CStr, target: &CStr, kind: &CStr) -> io::Result<()> {
    let lean = std::path::Path::new("/etc/pageroost-lean-python").try_exists()?;
    // SAFETY: live NUL terminated strings and no additional mount data.
    let ret = unsafe {
        libc::mount(
            src.as_ptr(),
            target.as_ptr(),
            kind.as_ptr(),
            mount_flags(target, lean),
            ptr::null(),
        )
    };
    checked(ret).map_err(|e| io::Error::other(format!("mount {target:?}: {e}")))?;
    Ok(())
}
fn listener() -> io::Result<File> {
    // SAFETY: socket returns a new descriptor. Ownership transfers to File on success.
    let fd = checked(unsafe {
        libc::socket(libc::AF_VSOCK, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0)
    })?;
    let file = unsafe { File::from_raw_fd(fd) };
    // SAFETY: sockaddr_vm is a plain kernel ABI structure, including zero padding.
    let mut addr: libc::sockaddr_vm = unsafe { std::mem::zeroed() };
    addr.svm_family = libc::AF_VSOCK as _;
    addr.svm_cid = libc::VMADDR_CID_ANY;
    addr.svm_port = PORT;
    // SAFETY: addr remains valid for bind and the descriptor stays owned by file.
    unsafe {
        checked(libc::bind(
            fd,
            ptr::from_ref(&addr).cast(),
            size_of_val(&addr) as _,
        ))?;
        checked(libc::listen(fd, 8))?;
    }
    Ok(file)
}
fn text(path: &str) -> io::Result<String> {
    Ok(fs::read_to_string(path)?.trim().to_owned())
}
fn reporting() -> io::Result<bool> {
    for device in fs::read_dir("/sys/bus/virtio/devices")? {
        let path = device?.path();
        if fs::read_to_string(path.join("device"))?.trim() == "0x0005" {
            // Linux exposes bit zero first. VIRTIO_BALLOON_F_REPORTING is bit 5.
            return Ok(fs::read(path.join("features"))?.get(5) == Some(&b'1'));
        }
    }
    Ok(false)
}
fn respond(mut conn: File) -> io::Result<bool> {
    let timeout = libc::timeval {
        tv_sec: 2,
        tv_usec: 0,
    };
    for opt in [libc::SO_RCVTIMEO, libc::SO_SNDTIMEO] {
        // SAFETY: timeout has the timeval ABI required by both options.
        checked(unsafe {
            libc::setsockopt(
                conn.as_raw_fd(),
                libc::SOL_SOCKET,
                opt,
                ptr::from_ref(&timeout).cast(),
                size_of_val(&timeout) as _,
            )
        })?;
    }
    let first = receive::<Wire>(&mut conn)?;
    let session = matches!(&first, Wire::Control(req) if req.op == Op::Session);
    if handle(&mut conn, first)? {
        return Ok(true);
    }
    if session {
        loop {
            // Reserve one of the eight worker slots only while the peer is
            // active. Keep the shorter socket timeout for incomplete frames.
            let mut fd = libc::pollfd {
                fd: conn.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one live file descriptor and a writable pollfd.
            let ready = unsafe { libc::poll(&mut fd, 1, 30_000) };
            if ready < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            if checked(ready)? == 0 || fd.revents & libc::POLLIN == 0 {
                return Ok(false);
            }
            let next = receive::<Wire>(&mut conn)?;
            if matches!(&next, Wire::Control(r) if matches!(r.op, Op::Hello | Op::Session)) {
                return Err(io::Error::other("unexpected handshake on open session"));
            }
            if handle(&mut conn, next)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn handle(conn: &mut File, frame: Wire) -> io::Result<bool> {
    let req = match frame {
        Wire::Work(job) => {
            if *STOPPING.lock().unwrap() {
                return Ok(false);
            }
            let out = crate::jobs::dispatch(job, &text("/proc/sys/kernel/random/boot_id")?);
            send(conn, &out)?;
            return Ok(false);
        }
        Wire::Control(req) => req,
    };
    if req.version != VERSION {
        return Err(io::Error::other("protocol version mismatch"));
    }
    let mem = text("/proc/meminfo")?;
    let available_kib = mem
        .lines()
        .find_map(|l| l.strip_prefix("MemAvailable:"))
        .and_then(|s| s.split_whitespace().next()?.parse().ok())
        .ok_or_else(|| io::Error::other("no MemAvailable"))?;
    let boot_id = text("/proc/sys/kernel/random/boot_id")?;
    let work_writable = text("/work/.pr-health")? == boot_id;
    let root_readonly = text("/proc/mounts")?.lines().any(|l| {
        let mut parts = l.split_whitespace();
        parts.nth(1) == Some("/")
            && parts
                .nth(1)
                .is_some_and(|s| s.split(',').any(|x| x == "ro"))
    });
    let reply = Reply {
        version: VERSION,
        op: req.op,
        nonce: req.nonce,
        pid: std::process::id(),
        profile: if std::path::Path::new("/sbin/pr-tool").exists() {
            CODING
        } else {
            PROFILE
        }
        .into(),
        image: text("/etc/pageroost-id")?,
        kernel: text("/proc/sys/kernel/osrelease")?,
        boot_id,
        available_kib,
        activity: crate::jobs::activity()?,
        root_readonly,
        work_writable,
        reporting: reporting()?,
        memory_controller: text("/sys/fs/cgroup/cgroup.controllers")?
            .split_whitespace()
            .any(|s| s == "memory"),
    };
    if req.op == Op::Shutdown {
        let mut stopping = STOPPING.lock().unwrap();
        if LIVE.load(Ordering::SeqCst) != 1 || crate::jobs::busy() {
            return Err(io::Error::other("guest busy"));
        }
        send(conn, &reply)?;
        *stopping = true;
    } else {
        send(conn, &reply)?;
    }
    Ok(req.op == Op::Shutdown)
}
pub fn run() -> io::Result<()> {
    eprintln!("PageRoost pr-init online pid={}", std::process::id());
    mount(c"proc", c"/proc", c"proc")?;
    mount(c"sysfs", c"/sys", c"sysfs")?;
    mount(c"tmpfs", c"/run", c"tmpfs")?;
    mount(c"cgroup2", c"/sys/fs/cgroup", c"cgroup2")?;
    mount(c"/dev/vdb", c"/work", c"ext4")?;
    fs::write("/work/.pr-health", text("/proc/sys/kernel/random/boot_id")?)?;
    if std::path::Path::new("/sbin/pr-tool").exists() {
        crate::jobs::setup()?;
    }
    let server = listener()?;
    eprintln!("PageRoost listening on vsock port {PORT}");
    loop {
        // SAFETY: no address requested. accept4 hands us a fresh connected descriptor.
        let fd = unsafe {
            libc::accept4(
                server.as_raw_fd(),
                ptr::null_mut(),
                ptr::null_mut(),
                libc::SOCK_CLOEXEC,
            )
        };
        if fd < 0 {
            let err = io::Error::last_os_error();
            match err.raw_os_error() {
                Some(libc::EINTR | libc::ECONNABORTED) => continue,
                Some(libc::EMFILE | libc::ENFILE | libc::ENOBUFS | libc::ENOMEM) => {
                    thread::sleep(Duration::from_millis(100));
                    continue;
                }
                _ => return Err(err),
            }
        }
        let conn = unsafe { File::from_raw_fd(checked(fd)?) };
        if LIVE.load(Ordering::SeqCst) >= 8 {
            continue;
        }
        LIVE.fetch_add(1, Ordering::SeqCst);
        let spawned = thread::Builder::new().spawn(move || {
            match respond(conn) {
                Ok(true) => {
                    // Allow virtio to deliver the final reply before stopping the guest.
                    thread::sleep(Duration::from_millis(40));
                    // Firecracker exits on the i8042 reset generated by reboot=k.
                    // Without an ACPI S5 power state RB_POWER_OFF would just halt.
                    // SAFETY: reached only as guest PID 1 after a shutdown request.
                    unsafe {
                        libc::sync();
                        checked(libc::umount(c"/work".as_ptr())).expect("unmount work");
                        checked(libc::reboot(libc::RB_AUTOBOOT)).expect("reboot");
                    }
                }
                Ok(false) => (),
                Err(e) => eprintln!("pr-init request failed: {e}"),
            }
            LIVE.fetch_sub(1, Ordering::SeqCst);
        });
        if let Err(error) = spawned {
            LIVE.fetch_sub(1, Ordering::SeqCst);
            eprintln!("pr-init: cannot start handler: {error}");
            thread::sleep(Duration::from_millis(50));
        }
    }
}
