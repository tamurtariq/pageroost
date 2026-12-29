use super::*;
use pr_protocol::{Activity, CODING, Tool};

#[test]
fn tuning_requires_adaptive_control() {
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
    let (mut s, _) = api(server, "GET /balloon/statistics ");
    let body = json!({"actual_mib":actual,"target_mib":0}).to_string();
    write!(
        s,
        "HTTP/1.1 200 OK\r\nContent-length: {}\r\n\r\n",
        body.len()
    )
    .unwrap();
    s.write_all(body.as_bytes()).unwrap();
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
