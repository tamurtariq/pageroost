use super::*;
use crate::tests::healthy;
use pr_protocol::{Action, Job, Outcome, Tool};
use std::{fs, os::unix::net::UnixListener, thread};

fn accept(listener: &UnixListener) -> UnixStream {
    let (mut s, _) = listener.accept().unwrap();
    s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let mut preamble = [0; 13];
    s.read_exact(&mut preamble).unwrap();
    assert_eq!(&preamble, b"CONNECT 5000\n");
    s.write_all(b"OK 19\n").unwrap();
    s
}

fn reply(s: &mut UnixStream, op: Op, boot: &str) {
    let req: Request = receive(s).unwrap();
    assert_eq!(req.op, op);
    let mut ack = healthy();
    ack.op = op;
    ack.boot_id = boot.into();
    ack.nonce = req.nonce;
    send(s, &ack).unwrap();
}

fn run_peer(
    label: &str,
    server: impl FnOnce(&UnixListener) + Send + 'static,
    client: impl FnOnce(&Path, &mut Session),
) {
    let path = std::env::temp_dir().join(format!("pr-stream-{}-{label}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let listener = UnixListener::bind(path.join("vsock.sock")).unwrap();
    let peer = thread::spawn(move || {
        server(&listener);
        listener
    });
    let mut session = Session::default();
    client(&path, &mut session);
    drop(session);
    let socket = peer.join().unwrap();
    socket.set_nonblocking(true).unwrap();
    assert_eq!(
        socket.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    fs::remove_dir_all(path).unwrap();
}

fn build(id: u64) -> Action {
    Action::Exec {
        id,
        tool: Tool::Build,
        value: 42,
        timeout_ms: 1000,
    }
}

#[test]
fn edit_response_must_match_id_and_never_replay() {
    run_peer(
        "edit-id",
        |listener| {
            let mut s = accept(listener);
            let j: Job = receive(&mut s).unwrap();
            send(
                &mut s,
                &Outcome {
                    boot_id: j.boot_id,
                    id: 12,
                    ..Default::default()
                },
            )
            .unwrap();
        },
        |path, _| {
            let edit = Action::Workspace {
                request: pr_protocol::Workspace::Edit {
                    id: 13,
                    path: "a".into(),
                    expected: "missing".into(),
                    change: pr_protocol::Change::Write("abc".into()),
                },
            };
            let e = job(path, "boot", edit).unwrap_err();
            assert!(!e.is::<BeforeSend>());
            assert_eq!(e.to_string(), "wrong execution response");
        },
    );
}

#[test]
fn transient_disconnect_reopens_only_read_only_cli_requests() {
    run_peer(
        "read-disconnect",
        |listener| {
            let mut first = accept(listener);
            let req: Request = receive(&mut first).unwrap();
            assert_eq!(req.op, Op::Probe);
            drop(first);
            reply(&mut accept(listener), Op::Probe, "boot1");
            for i in 0..2 {
                let mut s = accept(listener);
                let j: Job = receive(&mut s).unwrap();
                assert_eq!(j.action, Action::Status);
                if i == 1 {
                    send(
                        &mut s,
                        &Outcome {
                            boot_id: j.boot_id,
                            latest: 19,
                            ..Default::default()
                        },
                    )
                    .unwrap();
                }
            }
        },
        |path, _| {
            assert_eq!(inspect_probe(path).unwrap().boot_id, "boot1");
            assert_eq!(job(path, "boot1", Action::Status).unwrap().latest, 19);
        },
    );
}

#[test]
fn ordered_jobs_probes_and_shutdown_share_one_bridge() {
    run_peer(
        "reuse",
        |listener| {
            let mut s = accept(listener);
            reply(&mut s, Op::Session, "boot1");
            for id in 1..=1000 {
                let job: Job = receive(&mut s).unwrap();
                assert_eq!(job.action, build(id));
                send(
                    &mut s,
                    &Outcome {
                        id,
                        boot_id: job.boot_id,
                        ..Default::default()
                    },
                )
                .unwrap();
                reply(&mut s, Op::Probe, "boot1");
            }
            reply(&mut s, Op::Shutdown, "boot1");
        },
        |path, session| {
            session.probe(path, &healthy()).unwrap();
            for id in 1..=1000 {
                assert_eq!(session.job("boot1", build(id)).unwrap().id, id);
                session.probe(path, &healthy()).unwrap();
            }
            assert_eq!(session.generation, 1);
            session.shutdown().unwrap();
            assert!(session.stream.is_none());
        },
    );
}

#[test]
fn heartbeat_loss_requires_a_new_handshake_and_the_same_boot() {
    run_peer(
        "loss",
        |listener| {
            for boot in ["boot1", "rebooted", "boot1"] {
                let mut s = accept(listener);
                reply(&mut s, Op::Session, boot);
                if boot == "boot1" {
                    let probe: Request = receive(&mut s).unwrap();
                    assert_eq!(probe.op, Op::Probe);
                }
            }
        },
        |path, session| {
            session.probe(path, &healthy()).unwrap();
            assert!(session.probe(path, &healthy()).is_err());
            assert!(session.job("boot1", build(1)).is_err());
            let err = session.probe(path, &healthy()).unwrap_err();
            assert!(err.to_string().contains("stale session"));
            assert!(session.stream.is_none());
            session.probe(path, &healthy()).unwrap();
            assert_eq!(session.generation, 2);
            assert!(session.probe(path, &healthy()).is_err());
        },
    );
}

#[test]
fn ambiguous_or_mismatched_results_drop_the_stream_without_replay() {
    for case in ["eof", "short", "wrong-id", "wrong-boot"] {
        run_peer(
            case,
            move |listener| {
                let mut s = accept(listener);
                reply(&mut s, Op::Session, "boot1");
                let job: Job = receive(&mut s).unwrap();
                assert_eq!(job.action, build(42));
                match case {
                    "eof" => (),
                    "short" => s.write_all(&[0, 0, 0, 20, b'{']).unwrap(),
                    _ => send(
                        &mut s,
                        &Outcome {
                            boot_id: if case == "wrong-boot" {
                                "old".into()
                            } else {
                                job.boot_id
                            },
                            id: if case == "wrong-id" { 43 } else { 42 },
                            ..Default::default()
                        },
                    )
                    .unwrap(),
                }
            },
            |path, session| {
                session.probe(path, &healthy()).unwrap();
                assert!(session.job("boot1", build(42)).is_err());
                assert!(session.stream.is_none());
                assert!(session.job("boot1", build(43)).is_err());
            },
        );
    }
}
