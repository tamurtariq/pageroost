use crate::transport::{request, verify};
use pr_protocol::{Op, PROFILE, Reply, Request, VERSION, receive, send};
use std::{
    fs,
    io::{Read, Write},
    os::unix::net::UnixListener,
    thread,
};

pub(crate) fn healthy() -> Reply {
    Reply {
        version: VERSION,
        op: Op::Probe,
        nonce: 0,
        pid: 1,
        profile: PROFILE.into(),
        image: "expected".into(),
        kernel: "6.12.123-pageroost".into(),
        boot_id: "boot1".into(),
        available_kib: 1024,
        root_readonly: true,
        work_writable: true,
        reporting: true,
        memory_controller: true,
        activity: None,
    }
}

#[test]
fn reject_wrong_or_incomplete_guest() {
    verify(&healthy(), "expected", PROFILE, true).unwrap();
    assert!(verify(&healthy(), "other", PROFILE, true).is_err());
    for reply in [
        Reply {
            pid: 2,
            ..healthy()
        },
        Reply {
            work_writable: false,
            ..healthy()
        },
        Reply {
            root_readonly: false,
            ..healthy()
        },
        Reply {
            reporting: false,
            ..healthy()
        },
        Reply {
            memory_controller: false,
            ..healthy()
        },
        Reply {
            boot_id: String::new(),
            ..healthy()
        },
    ] {
        assert!(verify(&reply, "expected", PROFILE, true).is_err());
    }
}

#[test]
fn vsock_bridge_correlates_each_reply() {
    let dir = std::env::temp_dir().join(format!("pr-vsock-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let socket = dir.join("vsock.sock");
    let server = UnixListener::bind(&socket).unwrap();
    let peer = thread::spawn(move || {
        for mismatch in [false, true] {
            let (mut s, _) = server.accept().unwrap();
            let mut greeting = [0; 13];
            s.read_exact(&mut greeting).unwrap();
            assert_eq!(&greeting, b"CONNECT 5000\n");
            s.write_all(b"OK 1234\n").unwrap();
            let req: Request = receive(&mut s).unwrap();
            let reply = Reply {
                nonce: req.nonce ^ u64::from(mismatch),
                ..healthy()
            };
            send(&mut s, &reply).unwrap();
        }
    });
    let valid = request(&dir, Op::Probe);
    let stale = request(&dir, Op::Probe);
    peer.join().unwrap();
    fs::remove_file(socket).unwrap();
    fs::remove_dir(dir).unwrap();
    assert_eq!(valid.unwrap().boot_id, "boot1");
    assert!(stale.is_err());
}
