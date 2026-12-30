use super::*;
use pr_protocol::{Activity, CODING, Tool};

#[test]
fn tuning_requires_adaptive_control() {
    assert_eq!(
        Config::new(Control::Pulse, None, None).unwrap().limits,
        Limits::PULSE
    );
    assert!(Config::new(Control::Observe, Some(832), None).is_err());
    assert!(Config::new(Control::Timer, None, Some(5000)).is_err());
    let cfg = Config::new(Control::Adaptive, None, None).unwrap();
    assert_eq!(cfg.limits, Limits::M3);
    let cfg = Config::new(Control::Adaptive, Some(704), Some(6000)).unwrap();
    assert_eq!((cfg.limits.cap_mib(), cfg.limits.idle_ms()), (704, 6000));
}
use std::{
    fs,
    io::{BufRead, BufReader, Read},
    sync::mpsc,
};

fn api(listener: &UnixListener, method: &str) -> (UnixStream, Vec<u8>) {
    let (mut s, _) = listener.accept().unwrap();
    let mut reader = BufReader::new(&mut s);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert!(line.starts_with(method), "{line}");
    let mut length = 0;
    loop {
        line.clear();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" {
            break;
        }
        if let Some(n) = line.strip_prefix("Content-Length: ") {
            length = n.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    (s, body)
}
fn report(server: &UnixListener, actual: u64) {
    report_target(server, 0, actual);
}

fn report_target(server: &UnixListener, target: u64, actual: u64) {
    let (mut s, _) = api(server, "GET /balloon/statistics ");
    let body = json!({"actual_mib":actual,"target_mib":target}).to_string();
    write!(
        s,
        "HTTP/1.1 200 OK\r\nContent-length: {}\r\n\r\n",
        body.len()
    )
    .unwrap();
    s.write_all(body.as_bytes()).unwrap();
}

#[test]
fn settled_pulse_zeros_during_idle_and_wait_end_needs_no_patch() {
    let dir = std::env::temp_dir().join(format!("pr-pulse-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let server = UnixListener::bind(dir.join("api.sock")).unwrap();
    let hello = crate::tests::healthy();
    let mut actor = Actor {
        cpu: None,
        limit_builds: false,
        admission_feedback: None,
        channel: None,
        root: &dir,
        hello: &hello,
        device: true,
        control: Control::Pulse,
        listener: UnixListener::bind(dir.join("control.sock")).unwrap(),
        log: File::create_new(dir.join("policy.jsonl")).unwrap(),
        policy: Policy::new(Mode::Pulse, 2048),
        next_tick: 0,
        next_probe: u64::MAX,
        last: Stats::default(),
        expected: 0,
        available: 1960,
    };
    let now = ms();
    actor.policy.begin(now - 4000, 12);
    actor.policy.probe(now - 1000, Some(1960), 1350, false);
    actor.policy.probe(now, Some(1960), 1350, false);
    let peer = thread::spawn(move || {
        let cap = Limits::PULSE.cap_mib();
        report(&server, 0);
        let (mut s, body) = api(&server, "PATCH /balloon ");
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["amount_mib"],
            cap
        );
        s.write_all(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap();
        report_target(&server, cap, cap);
        let (mut s, body) = api(&server, "PATCH /balloon ");
        assert_eq!(body, br#"{"amount_mib":0}"#);
        s.write_all(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap();
        report(&server, 64);
        report(&server, 0);
    });
    actor.tick().unwrap();
    actor.tick().unwrap();
    peer.join().unwrap();
    assert_eq!((actor.expected, actor.last.actual_mib), (0, 0));
    assert!(!actor.policy.end(12));
    assert!(
        fs::read_to_string(dir.join("policy.jsonl"))
            .unwrap()
            .contains(r#""reason":"settled""#)
    );
    drop(actor);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn lost_heartbeat_uses_fresh_probes_and_invalidates_quiet_time() {
    for persistent in [false, true] {
        exercise_heartbeat_loss(persistent);
    }
}

fn exercise_heartbeat_loss(persistent: bool) {
    let dir = std::env::temp_dir().join(format!("pr-heartbeat-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let server = UnixListener::bind(dir.join("vsock.sock")).unwrap();
    let hello = crate::tests::healthy();
    let mut actor = Actor {
        cpu: None,
        limit_builds: false,
        admission_feedback: None,
        channel: persistent.then(transport::Session::default),
        root: &dir,
        hello: &hello,
        device: true,
        control: Control::Pulse,
        listener: UnixListener::bind(dir.join("control.sock")).unwrap(),
        log: File::create_new(dir.join("policy.jsonl")).unwrap(),
        policy: Policy::new(Mode::Pulse, 2048),
        next_tick: 0,
        next_probe: 0,
        last: Stats::default(),
        expected: 0,
        available: 1960,
    };
    let peer = thread::spawn(move || {
        let mut nonces = std::collections::HashSet::new();
        for i in 0..3 {
            let (mut s, _) = server.accept().unwrap();
            let mut header = [0; 13];
            s.read_exact(&mut header).unwrap();
            s.write_all(b"OK 19\n").unwrap();
            let request: pr_protocol::Request = receive(&mut s).unwrap();
            assert_eq!(request.op, if persistent { Op::Session } else { Op::Probe });
            assert!(nonces.insert(request.nonce));
            if i == 2 || (persistent && i == 0) {
                let mut reply = crate::tests::healthy();
                reply.op = request.op;
                reply.nonce = request.nonce;
                send(&mut s, &reply).unwrap();
                if i == 0 {
                    // Disconnect after consuming a probe on an established stream.
                    let probe: pr_protocol::Request = receive(&mut s).unwrap();
                    assert_eq!(probe.op, Op::Probe);
                    assert!(nonces.insert(probe.nonce));
                }
            }
        }
    });
    if persistent {
        actor.heartbeat(ms()).unwrap();
        assert_eq!(actor.generation(), Some(1));
    }
    let now = ms();
    actor.policy.begin(now - 4000, 1);
    actor.policy.probe(now - 1000, Some(1960), 1350, false);
    actor.policy.probe(now, Some(1960), 1350, false);
    actor.heartbeat(now).unwrap();
    assert_eq!(actor.generation(), persistent.then_some(2));
    assert_eq!(
        actor.policy.tick(ms(), 0, 0),
        Decision::Hold("missing_or_busy")
    );
    peer.join().unwrap();
    drop(actor);
    fs::remove_dir_all(dir).unwrap();
}

fn simulate(lost: bool) {
    let dir = std::env::temp_dir().join(format!("pr-m3-{}-{lost}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let server = UnixListener::bind(dir.join("api.sock")).unwrap();
    let vsock = UnixListener::bind(dir.join("vsock.sock")).unwrap();
    let mut hello = crate::tests::healthy();
    hello.profile = CODING.into();
    hello.activity = Some(Activity {
        busy: false,
        worker: None,
        oom: 0,
        tool_oom: 0,
        file_kib: 0,
        refaults: 0,
    });
    let mut actor = Actor {
        cpu: None,
        limit_builds: false,
        admission_feedback: None,
        channel: None,
        root: &dir,
        hello: &hello,
        device: true,
        control: Control::Declared,
        listener: UnixListener::bind(dir.join("control.sock")).unwrap(),
        log: File::create_new(dir.join("policy.jsonl")).unwrap(),
        policy: Policy::new(Mode::Declared, 2048),
        next_tick: 0,
        next_probe: u64::MAX,
        last: Stats::default(),
        expected: 0,
        available: 1800,
    };
    let now = ms();
    actor.policy.begin(now - 3100, 1);
    actor.policy.probe(now - 1000, Some(1800), 0, false);
    actor.policy.probe(now, Some(1800), 0, false);
    let (signal, queued) = mpsc::channel();
    let client = dir.clone();
    let peer = thread::spawn(move || {
        report(&server, 0);
        let (mut s, body) = api(&server, "PATCH /balloon ");
        assert_eq!(body, br#"{"amount_mib":1024}"#);
        // Queue a real request while the sole writer still awaits its PATCH.
        let mut pending = UnixStream::connect(client.join("control.sock")).unwrap();
        send(
            &mut pending,
            &Job {
                boot_id: "boot1".into(),
                version: VERSION,
                action: Action::Exec {
                    id: 1,
                    tool: Tool::Build,
                    value: 0,
                    timeout_ms: 10000,
                },
            },
        )
        .unwrap();
        signal.send(()).unwrap();
        if !lost {
            s.write_all(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap();
        }
        drop(s);
        let (mut s, body) = api(&server, "PATCH /balloon ");
        assert_eq!(body, br#"{"amount_mib":0}"#);
        s.write_all(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap();
        report(&server, 256);
        vsock.set_nonblocking(true).unwrap();
        assert_eq!(
            vsock.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        report(&server, 0);
        if !lost {
            report(&server, 0);
            vsock.set_nonblocking(false).unwrap();
            let (mut s, _) = vsock.accept().unwrap();
            let mut hello = [0; 13];
            s.read_exact(&mut hello).unwrap();
            assert_eq!(&hello, b"CONNECT 5000\n");
            s.write_all(b"OK 5678\n").unwrap();
            let job: Job = receive(&mut s).unwrap();
            assert!(matches!(job.action, Action::Exec { id: 1, .. }));
            send(
                &mut s,
                &Outcome {
                    boot_id: job.boot_id,
                    state: "exited".into(),
                    id: 1,
                    exit: Some(0),
                    ..Default::default()
                },
            )
            .unwrap();
            let reply: Outcome = receive(&mut pending).unwrap();
            assert_eq!(reply.id, 1);
        }
    });
    let result = actor.tick();
    queued.recv().unwrap();
    if lost {
        assert!(result.is_err());
        actor.stop().unwrap(); // Supervisor quarantines without processing the queued Exec.
    } else {
        result.unwrap();
        actor.step().unwrap();
    }
    peer.join().unwrap();
    assert_eq!(actor.expected, 0);
    let events = fs::read_to_string(dir.join("policy.jsonl")).unwrap();
    assert_eq!(events.matches("\"event\":\"zero\"").count(), 1);
    assert_eq!(
        events.matches("\"event\":\"command\"").count(),
        usize::from(!lost)
    );
    drop(actor);
    fs::remove_dir_all(dir).unwrap();
}
#[test]
fn arrival_during_inflation_orders_zero_then_dispatch() {
    simulate(false)
}
#[test]
fn lost_reply_restores_and_quarantines() {
    simulate(true)
}
