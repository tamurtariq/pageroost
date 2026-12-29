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
fn put(root: &Path, route: &str, body: Value) -> Result<()> {
    api(root, "PUT", route, &serde_json::to_vec(&body)?, "204")
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Mode {
    Stock,
    Passive,
    Reporting,
}
pub fn configure(root: &Path, cid: u32, mode: Mode) -> Result<()> {
    put(
        root,
        "/machine-config",
        json!({"vcpu_count":1,"mem_size_mib":2048,"smt":false}),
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
    writeln!(stream, "CONNECT {PORT}")?;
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
    // A reset before CONNECT is acknowledged cannot have delivered a job.
    let mut stream = match bridge(root) {
        Err(e)
            if e.downcast_ref::<std::io::Error>().is_some_and(|e| {
                matches!(
                    e.kind(),
                    std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::BrokenPipe
                        | std::io::ErrorKind::UnexpectedEof
                )
            }) =>
        {
            bridge(root)
        }
        other => other,
    }
    .context("connect before sending job")?;
    stream.set_read_timeout(Some(Duration::from_secs(13)))?;
    let mut frame = Vec::new();
    send(
        &mut frame,
        &pr_protocol::Job {
            version: VERSION,
            boot_id: boot_id.into(),
            action,
        },
    )?;
    stream.write_all(&frame).context("sending guest request")?;
    let out: pr_protocol::Outcome = receive(&mut stream).context("receiving guest result")?;
    ensure!(out.boot_id == boot_id, "wrong guest generation");
    Ok(out)
}
pub fn request(root: &Path, op: Op) -> Result<Reply> {
    let mut stream = bridge(root)?;
    let mut nonce = [0; 8];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut nonce)?;
    let nonce = u64::from_ne_bytes(nonce);
    send(
        &mut stream,
        &Request {
            version: VERSION,
            op,
            nonce,
        },
    )?;
    let reply: Reply = receive(&mut stream)?;
    ensure!(
        reply.version == VERSION && reply.nonce == nonce && reply.op == op,
        "invalid reply to {op:?}"
    );
    Ok(reply)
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
