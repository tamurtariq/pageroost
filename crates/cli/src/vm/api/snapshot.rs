//! A checkpoint belongs to one lease and is consumed before admitting work.
//! Only the supervisor starts or reaps Firecracker. The API requests a wake
//! under the session gate, then releases it while the supervisor does I/O.
mod sparse;
use super::{
    idle,
    lease::{Config, Gate, Timer, now},
};
use crate::{
    transport,
    vm::{FC, JAILER, Jail, STOP, Slot, Work, job, pin, recovery, sha},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::Write,
    os::unix::fs::{FileExt, MetadataExt},
    path::Path,
    sync::atomic::Ordering,
    thread,
    time::{Duration, Instant},
};

const RAM: u64 = 2048 * 1024 * 1024;
const COMMIT: &str = "checkpoint.json";
const REQUEST: &str = "restore.request";

pub(super) fn validate(idle: Option<u64>, snapshot: Option<u64>, ttl: u32) -> Result<()> {
    if let Some(ms) = snapshot {
        ensure!(
            idle.is_some_and(|d| ms > d) && (1000..u64::from(ttl) * 1000).contains(&ms),
            "invalid_snapshot_ms"
        );
    }
    Ok(())
}

pub(in crate::vm) fn track() -> Result<bool> {
    let Some(raw) = std::env::var_os("PAGEROOST_API_LEASE") else {
        return Ok(false);
    };
    let c: Config = serde_json::from_str(raw.to_str().context("invalid lease")?)?;
    validate(c.idle_ms, c.snapshot_ms, c.ttl_s)?;
    Ok(c.snapshot_ms.is_some())
}

pub(super) fn saved(g: &Gate) -> Result<bool> {
    Ok(g.base.join(COMMIT).try_exists()?)
}

pub(super) fn due(g: &Gate, delay: u64) -> Result<bool> {
    let mut time = [0; 8];
    File::open(g.base.join("agent.flight"))?.read_exact_at(&mut time, 0)?;
    Ok(now()?.saturating_sub(u64::from_le_bytes(time)) >= delay)
}

fn file(path: &Path) -> Result<File> {
    let m = path.symlink_metadata()?;
    ensure!(m.is_file() && m.nlink() == 1, "invalid checkpoint backing");
    Ok(File::open(path)?)
}

// During continuous supervision the jail is private, with no live VMM.
// Check inode identity and mutation times before lazy paging. Rehash the
// entire checkpoint when taking ownership after a supervisor crash.
fn stamp(path: &Path) -> Result<Value> {
    let m = file(path)?.metadata()?;
    Ok(json!([
        m.dev(),
        m.ino(),
        m.len(),
        m.ctime(),
        m.ctime_nsec(),
        m.mtime(),
        m.mtime_nsec()
    ]))
}

fn binding(g: &Gate, s: Slot) -> Result<Value> {
    let root = Path::new(s.root);
    Ok(json!({
        "version":1,"slot":s.name,"name":g.lease.name,"generation":g.lease.generation,"config":g.lease.config,
        "host":fs::read_to_string("/proc/sys/kernel/random/boot_id")?.trim(),
        "memory":stamp(&root.join("memory"))?,"work":stamp(&root.join("work.ext4"))?,
        "root":stamp(&root.join("rootfs.ext4"))?,"state":sha(&root.join("state"))?,
        "identity":sha(&g.base.join("identity"))?,"firecracker":FC
    }))
}

fn manifest(g: &Gate, s: Slot) -> Result<Value> {
    let root = Path::new(s.root);
    for name in ["state", "work.ext4", "rootfs.ext4"] {
        file(&root.join(name))?.sync_all()?;
    }
    let memory = file(&root.join("memory"))?;
    memory.sync_all()?;
    Ok(json!({
        "binding":binding(g,s)?, "memory":sparse::digest(&memory,RAM)?,
        "workspace":sha(&root.join("work.ext4"))?,"rootfs":sha(&root.join("rootfs.ext4"))?
    }))
}

pub(super) fn save(j: &mut Jail, g: &Gate) -> Result<()> {
    let _flight = g.flight()?;
    g.admit(&g.lease.generation)?;
    let root = Path::new(j.slot.root);
    ensure!(transport::paused(root)?, "not paused");
    recovery::reserve_space()?;
    transport::snapshot(root)?;
    let next = root.join("save-memory");
    let ram = root.join("memory");
    if ram.try_exists()? {
        let delta = File::options().read(true).write(true).open(&next)?;
        sparse::merge(&file(&ram)?, &delta, RAM)?;
    }
    fs::rename(next, ram)?;
    fs::rename(root.join("save-state"), root.join("state"))?;
    let data = manifest(g, j.slot)?;
    File::open(root)?.sync_all()?;
    let tmp = g.base.join("checkpoint.new");
    let mut out = File::create_new(&tmp)?;
    out.write_all(&serde_json::to_vec(&data)?)?;
    out.sync_all()?;
    fs::rename(tmp, g.base.join(COMMIT))?;
    j.lease.sync_all()?;
    j.reap()?;
    recovery::record(j.slot, &j.lease, false, None)?;
    for name in ["memory", "state", "work.ext4", "rootfs.ext4"] {
        if let Err(e) = idle::shed_cache(&root.join(name)) {
            eprintln!("cache advice: {e:#}");
        }
    }
    Ok(())
}

fn load(j: &mut Jail, g: &Gate) -> Result<()> {
    let s = j.slot;
    let root = Path::new(s.root);
    g.admit(&g.lease.generation)?;
    let committed: Value = serde_json::from_slice(&fs::read(g.base.join(COMMIT))?)?;
    ensure!(
        committed["binding"] == binding(g, s)?,
        "snapshot integrity mismatch"
    );
    pin(&g.base.join("bin/jailer"), JAILER)?;
    pin(&g.base.join("bin/firecracker"), FC)?;
    for name in [
        "api.sock",
        "vsock.sock",
        "firecracker",
        "firecracker.pid",
        "dev/kvm",
        "dev/userfaultfd",
        "dev/net/tun",
        "dev/urandom",
    ] {
        let path = root.join(name);
        if path.try_exists()? {
            fs::remove_file(path)?;
        }
    }
    j.start()?;
    let deadline = Instant::now() + Duration::from_secs(4);
    while let Err(e) = transport::ready(root) {
        j.check()?;
        ensure!(Instant::now() < deadline, "restore API deadline: {e:#}");
        thread::sleep(Duration::from_millis(2));
    }
    ensure!(
        fs::metadata(format!("/proc/{}", j.child.as_ref().unwrap().id()))?.uid() == s.uid,
        "restore privilege drop failed"
    );
    transport::restore(root)?;
    transport::pause(root, false)?;
    let deadline = Instant::now() + Duration::from_secs(4);
    let status = loop {
        match job(root, &g.lease.generation, Work::Status) {
            Ok(out) => break out,
            Err(e) if Instant::now() >= deadline => return Err(e),
            Err(_) => {
                j.check()?;
                thread::sleep(Duration::from_millis(5));
            }
        }
    };
    ensure!(
        status.state == "ok" && status.active.is_none() && status.boot_id == g.lease.generation,
        "resume_unverified"
    );
    idle::touch(&g.flight()?)?;
    Ok(())
}

pub(super) fn service(j: &mut Jail, g: &Gate) -> Result<()> {
    if !g.base.join(REQUEST).try_exists()? {
        return Ok(());
    }
    let result = load(j, g);
    fs::remove_file(g.base.join(REQUEST))?;
    if let Err(err) = result {
        j.reap()?;
        recovery::record(j.slot, &j.lease, false, None)?;
        eprintln!("Restore failed: {err:#}");
        return Ok(());
    }
    fs::remove_file(g.base.join(COMMIT))?;
    j.lease.sync_all()?;
    fs::remove_file(g.base.join("agent.paused"))?;
    Ok(())
}

pub(super) fn request(slot: Slot, g: Gate) -> Result<Gate> {
    let path = g.base.join(REQUEST);
    if !path.try_exists()? {
        File::create_new(path)?;
    }
    let lease = super::lease::Lease::read(&g.base)?;
    drop(g);
    let start = Instant::now();
    loop {
        ensure!(start.elapsed() < Duration::from_secs(35), "restore_timeout");
        thread::sleep(Duration::from_millis(5));
        let next = Gate::open(slot)?;
        ensure!(
            next.lease.name == lease.name && next.lease.config == lease.config,
            "stale_generation"
        );
        next.admit(&lease.generation)?;
        if !next.base.join(REQUEST).try_exists()? {
            ensure!(!saved(&next)?, "restore_failed");
            return Ok(next);
        }
    }
}

pub(in crate::vm) fn resume(slot: Slot, lease: File) -> Result<()> {
    let gate = Gate::open(slot)?;
    let boot = gate.lease.generation.clone();
    gate.admit(&boot)?;
    ensure!(
        gate.lease.config.snapshot_ms.is_some() && idle::marked(&gate)? && saved(&gate)?,
        "no parked checkpoint"
    );
    let committed: Value = serde_json::from_slice(&fs::read(gate.base.join(COMMIT))?)?;
    ensure!(
        committed == manifest(&gate, slot)?,
        "snapshot integrity mismatch"
    );
    let timer = Timer::parked(&gate.lease);
    gate.admit(&boot)?;
    recovery::record(slot, &lease, false, None)?;
    if gate.base.join(REQUEST).try_exists()? {
        fs::remove_file(gate.base.join(REQUEST))?;
    }
    let mut j = Jail {
        slot,
        lease,
        child: None,
        owned: true,
    };
    eprintln!(
        "Reattached checkpoint for {}. Waiting for agent requests.",
        gate.lease.name
    );
    drop(gate);
    supervise(&mut j, timer, boot)?;
    j.cleanup()
}

pub(in crate::vm) fn supervise(j: &mut Jail, mut timer: Timer, boot: String) -> Result<String> {
    let s = j.slot;
    let base = Path::new(s.base);
    while !base.join("stopping").try_exists()? && !STOP.load(Ordering::Relaxed) {
        if j.child.is_some() {
            j.check()?;
        }
        if timer.expired(j)? {
            if !base.join("stopping").try_exists()? {
                File::create_new(base.join("stopping"))?;
            }
            break;
        }
        thread::sleep(Duration::from_millis(if j.child.is_some() {
            25
        } else {
            5
        }));
    }
    if j.child.is_some() {
        idle::wake(&Gate::open(s)?, s)?;
        ensure!(
            transport::request(Path::new(s.root), pr_protocol::Op::Shutdown)?.boot_id == boot,
            "shutdown identity mismatch"
        );
        j.wait()?;
    }
    Ok(boot)
}
