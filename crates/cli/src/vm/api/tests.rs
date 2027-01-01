use super::*;
use std::fs;

#[test]
fn source_stays_under_the_configured_root() {
    let root = Path::new("/projects");
    for invalid in [
        "",
        "..",
        "./../x",
        "x/../../outside",
        "/tmp/project",
        "child\0bad",
    ] {
        assert!(source(root, Path::new(invalid)).is_err());
    }
    assert_eq!(
        source(root, Path::new("org/name")).unwrap(),
        root.join("org/name")
    );
}

#[test]
fn explicit_execution_is_bounded() {
    for (id, tool, timeout) in [
        (0, Tool::Test, 1),
        (1, Tool::Build, 0),
        (1, Tool::Test, pr_protocol::MAX_TOOL_MS + 1),
        (1, Tool::Edit, 1),
        (1, Tool::Search, 1),
        (1, Tool::Burst, 1),
    ] {
        assert!(execution(id, tool, timeout).is_err());
    }
    for tool in [Tool::Build, Tool::Test] {
        assert!(execution(9, tool, pr_protocol::MAX_TOOL_MS).is_ok());
        assert_eq!(
            execution(9, tool, 10000).unwrap(),
            Work::Exec {
                id: 9,
                tool,
                timeout_ms: 10000,
                value: 0
            }
        );
    }
}

#[test]
fn reject_ambiguous_or_unversioned_requests() {
    for invalid in [
        json!({"request":{"op":"list"}}),
        json!({"version":1,"request":{"op":"list","uid":1}}),
        json!({"version":1,"request":{"op":"session","name":"x","action":{"op":"destroy"}}}),
        json!({"version":1,"request":{"op":"session","name":"x","generation":"g","action":{"op":"cancel","id":-1}}}),
        json!({"version":1,"request":{"op":"create","name":"x","runtime":"c","workspace":"a","ttl_s":10,"cache":"/tmp"}}),
    ] {
        assert!(serde_json::from_value::<Request>(invalid).is_err());
    }
    let svc = Service {
        uid: 1000,
        root: "/projects".into(),
        cache: "/cache".into(),
        creating: Mutex::new(()),
    };
    let req = serde_json::from_value(json!({"version":2,"request":{"op":"list"}})).unwrap();
    assert_eq!(
        svc.handle(req).unwrap_err().to_string(),
        "unsupported_version"
    );
}

#[test]
fn renew_is_atomic_and_cannot_resurrect_an_expired_lease() {
    let temp = std::env::temp_dir().join(format!("pr-api-{}", std::process::id()));
    fs::create_dir(&temp).unwrap();
    let mut lease = Lease {
        config: Config {
            uid: 1,
            idle_ms: None,
            snapshot_ms: None,
            adaptive_idle: false,
            runtime: "python".into(),
            ttl_s: 5,
            source_hash: "test".into(),
        },
        name: "agent".into(),
        generation: "boot".into(),
        until: 150,
    };
    lease.renew(&temp, 140).unwrap();
    assert_eq!(lease.until, 5140);
    fs::write(temp.join("agent.new"), b"partial").unwrap();
    assert_eq!(Lease::read(&temp).unwrap().until, 5140);
    lease.renew(&temp, 200).unwrap();
    assert!(!temp.join("agent.new").exists());
    for time in [5200, 5400] {
        assert!(lease.renew(&temp, time).is_err());
    }
    let stored = Lease::read(&temp).unwrap();
    assert_eq!(stored.config, lease.config);
    assert_eq!(stored.until, 5200);
    fs::remove_file(temp.join("agent.json")).unwrap();
    fs::remove_dir(temp).unwrap();
}

#[test]
fn adaptive_idle_is_opt_in_and_bound_to_its_lease() {
    let mut raw = json!({"uid":1000,"runtime":"python","source_hash":"h",
        "ttl_s":60,"idle_ms":500,"snapshot_ms":1500});
    let fixed: Config = serde_json::from_value(raw.clone()).unwrap();
    assert_eq!(serde_json::to_value(&fixed).unwrap(), raw);
    raw["adaptive_idle"] = json!(true);
    let adaptive: Config = serde_json::from_value(raw.clone()).unwrap();
    assert_ne!(fixed, adaptive);
    assert_eq!(serde_json::to_value(adaptive).unwrap(), raw);
    raw["adaptive_idle"] = json!("yes");
    assert!(serde_json::from_value::<Config>(raw).is_err());
}

#[test]
fn suspension_must_leave_time_before_expiration() {
    for (ms, ttl, valid) in [
        (0, 5, false),
        (249, 5, false),
        (250, 2, true),
        (1999, 2, true),
        (2000, 2, false),
        (u64::MAX, 5, false),
    ] {
        assert_eq!(idle::validate(ms, ttl).is_ok(), valid);
    }
    let legacy: Config = serde_json::from_value(json!({
        "uid":1000,"runtime":"c","source_hash":"source","ttl_s":10
    }))
    .unwrap();
    assert_eq!(legacy.idle_ms, None);
    assert_eq!(legacy.snapshot_ms, None);
    assert!(!legacy.adaptive_idle);
    assert!(
        serde_json::to_value(&legacy)
            .unwrap()
            .get("adaptive_idle")
            .is_none()
    );
    assert!(snapshot::validate(Some(250), None, 10, true).is_err());
    assert!(snapshot::validate(Some(250), Some(1000), 10, true).is_ok());
    for (idle, delay, valid) in [
        (None, None, true),
        (Some(250), None, true),
        (None, Some(1000), false),
        (Some(250), Some(999), false),
        (Some(1000), Some(1000), false),
        (Some(250), Some(1000), true),
        (Some(1000), Some(1999), true),
        (Some(250), Some(2000), false),
        (Some(250), Some(u64::MAX), false),
    ] {
        assert_eq!(snapshot::validate(idle, delay, 2, false).is_ok(), valid);
    }
}

#[test]
fn a_lost_resume_reply_is_reconciled_before_removing_intent() {
    use crate::vm::Slot;
    use pr_protocol::{Job, Outcome, receive, send};
    use std::{
        io::{BufRead, BufReader, Write},
        os::unix::net::UnixListener,
        thread,
    };

    let temp = std::env::temp_dir().join(format!("pr-wake-{}", std::process::id()));
    fs::create_dir(&temp).unwrap();
    let root = temp.join("root");
    fs::create_dir(&root).unwrap();
    let slot = Slot {
        base: Box::leak(temp.to_str().unwrap().to_owned().into_boxed_str()),
        root: Box::leak(root.to_str().unwrap().to_owned().into_boxed_str()),
        uid: 1,
        cid: 3,
        name: "test",
    };
    for name in ["agent.lock", "agent.flight", "agent.paused"] {
        fs::File::create_new(temp.join(name)).unwrap();
    }
    fs::write(temp.join("name"), "agent").unwrap();
    let mut lease = Lease {
        config: Config {
            uid: 1,
            runtime: "c".into(),
            ttl_s: 60,
            source_hash: "hash".into(),
            idle_ms: Some(250),
            snapshot_ms: None,
            adaptive_idle: false,
        },
        generation: "boot".into(),
        name: "agent".into(),
        until: u64::MAX,
    };
    lease.renew(&temp, now().unwrap()).unwrap();
    let gate = Gate::open(slot).unwrap();
    let api = UnixListener::bind(root.join("api.sock")).unwrap();
    let vsock = UnixListener::bind(root.join("vsock.sock")).unwrap();
    let server = thread::spawn(move || {
        // The VM resumed but the server died before clearing its marker.
        // Never send a second PATCH, and never accept a foreign guest.
        for boot in ["stale", "boot"] {
            let (mut s, _) = api.accept().unwrap();
            let mut http = BufReader::new(&s);
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                assert!(http.read_line(&mut head).unwrap() > 0);
            }
            assert!(head.starts_with("GET / HTTP/1.1"));
            let body = r#"{"state":"Running"}"#;
            write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
            let (mut conn, _) = vsock.accept().unwrap();
            let mut handshake = String::new();
            BufReader::new(&conn).read_line(&mut handshake).unwrap();
            assert_eq!(handshake, "CONNECT 5000\n");
            conn.write_all(b"OK 17\n").unwrap();
            let req: Job = receive(&mut conn).unwrap();
            assert_eq!(req.action, Work::Status);
            send(
                &mut conn,
                &Outcome {
                    boot_id: boot.into(),
                    state: "ok".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        }
    });
    assert!(idle::wake(&gate, slot).is_err());
    assert!(idle::marked(&gate).unwrap());
    assert_eq!(idle::wake(&gate, slot).unwrap().unwrap().0.boot_id, "boot");
    assert!(!idle::marked(&gate).unwrap());
    assert!(idle::wake(&gate, slot).unwrap().is_none());
    let flight = gate.flight().unwrap();
    idle::touch(&flight).unwrap();
    assert_eq!(idle::tick(&gate, slot, 10000).unwrap(), 50);
    drop(flight);
    assert!(idle::tick(&gate, slot, 10000).unwrap() > 0);
    drop(gate);
    server.join().unwrap();
    fs::remove_dir_all(&temp).unwrap();
}
