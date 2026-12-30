use super::{Request, Service};
use crate::vm::STOP;
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{
    fs::{self, DirBuilder, File, Permissions},
    io::{self, Read},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt, chown},
            net::{UnixListener, UnixStream},
        },
    },
    path::Path,
    sync::{Arc, Mutex, atomic::Ordering},
    thread,
    time::{Duration, Instant},
};

fn owner(stream: &UnixStream) -> Result<u32> {
    let mut peer = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut size = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: peer and size are writable and the connected socket stays open.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut peer).cast(),
            &mut size,
        )
    };
    ensure!(
        rc == 0 && size as usize == size_of::<libc::ucred>(),
        "peer identity unavailable"
    );
    Ok(peer.uid)
}

// SO_RCVTIMEO alone restarts on every byte. Bound the whole input frame.
struct Frame<'a> {
    socket: &'a mut UnixStream,
    deadline: Instant,
}

impl Read for Frame<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.socket.set_read_timeout(Some(left))?;
        self.socket.read(bytes)
    }
}

fn request(mut stream: UnixStream, service: &Service) -> Result<()> {
    ensure!(owner(&stream)? == service.uid, "unauthorized peer");
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut frame = Frame {
        socket: &mut stream,
        deadline: Instant::now() + Duration::from_secs(2),
    };
    let result = pr_protocol::receive::<Request>(&mut frame)
        .context("invalid_request")
        .and_then(|req| service.handle(req));
    let response = match result {
        Ok(data) => json!({"version":1,"ok":true,"data":data}),
        Err(e) => json!({"version":1,"ok":false,"error":e.to_string()}),
    };
    pr_protocol::send(&mut stream, &response)?;
    Ok(())
}

pub(in crate::vm) fn serve(root: &Path, cache: &Path) -> Result<()> {
    let uid: u32 = std::env::var("SUDO_UID")
        .context("start serve via ./pageroost as a normal user")?
        .parse()?;
    let gid: u32 = std::env::var("SUDO_GID")?.parse()?;
    ensure!(
        uid != 0 && gid != 0 && uid != u32::MAX && gid != u32::MAX,
        "expected non-root caller"
    );
    let root = root.canonicalize()?;
    ensure!(
        root.is_dir() && root.parent().is_some(),
        "choose a project directory below /"
    );
    let service = Arc::new(Service {
        uid,
        root,
        cache: cache.canonicalize()?,
        creating: Mutex::new(()),
    });
    let dir = Path::new("/run").join(format!("pageroost-api-{uid}"));
    match DirBuilder::new().mode(0o711).create(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    let m = dir.symlink_metadata()?;
    ensure!(
        m.is_dir() && m.uid() == 0 && m.mode() & 0o022 == 0,
        "untrusted socket directory"
    );
    fs::set_permissions(&dir, Permissions::from_mode(0o711))?;
    let lock = File::open(&dir)?;
    lock.try_lock().context("agent API already running")?;
    let path = dir.join("v1.sock");
    if let Ok(meta) = path.symlink_metadata() {
        ensure!(meta.file_type().is_socket(), "unexpected socket path");
        fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, Permissions::from_mode(0o600))?;
    chown(&path, Some(uid), None)?;
    eprintln!("PageRoost v1 listening on {}", path.display());
    let mut poll = libc::pollfd {
        fd: listener.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    while !STOP.load(Ordering::Relaxed) {
        // SAFETY: one valid pollfd backed by the live listener.
        let rc = unsafe { libc::poll(&mut poll, 1, 250) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err.into());
        }
        if rc == 0 {
            continue;
        }
        let (stream, _) = listener.accept()?;
        // One worker per bounded request. A single owner holds the remaining Arc.
        if Arc::strong_count(&service) > 32 {
            continue;
        }
        let state = Arc::clone(&service);
        if let Err(error) = thread::Builder::new().spawn(move || {
            let _ = request(stream, &state);
        }) {
            eprintln!("API worker unavailable: {error}");
        }
    }
    fs::remove_file(path)?;
    while Arc::strong_count(&service) > 1 {
        thread::sleep(Duration::from_millis(25))
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn socket_checks_peer_and_rejects_invalid_frames() {
    use std::io::Write;
    let (mut client, mut peer) = UnixStream::pair().unwrap();
    let uid = owner(&peer).unwrap();
    let mut service = Service {
        uid: uid.wrapping_add(1),
        root: "/".into(),
        cache: "/".into(),
        creating: Mutex::new(()),
    };
    let mut late = Frame {
        socket: &mut peer,
        deadline: Instant::now(),
    };
    assert_eq!(
        late.read(&mut [0; 1]).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    assert_eq!(
        request(peer.try_clone().unwrap(), &service)
            .unwrap_err()
            .to_string(),
        "unauthorized peer"
    );
    service.uid = uid;
    client.write_all(&65537_u32.to_be_bytes()).unwrap();
    request(peer, &service).unwrap();
    let result: serde_json::Value = pr_protocol::receive(&mut client).unwrap();
    assert_eq!(
        result,
        json!({"version":1,"ok":false,"error":"invalid_request"})
    );
}
