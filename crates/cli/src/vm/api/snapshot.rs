//! A checkpoint belongs to one lease and is consumed before admitting work.
//! Only the supervisor starts or reaps Firecracker. The API requests a wake
//! under the session gate, then releases it while the supervisor does I/O.
mod hints;
mod readers;
mod rollback;
mod sparse;
mod wait;
use super::{
    idle,
    lease::{Config, Gate, Timer},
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
    os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt},
    path::Path,
    sync::atomic::Ordering,
    thread,
    time::{Duration, Instant},
};

pub(super) const RAM: u64 = 2048 * 1024 * 1024;
const COMMIT: &str = "checkpoint.json";
const REQUEST: &str = "restore.request";

pub(super) fn validate(
    idle: Option<u64>,
    snapshot: Option<u64>,
    ttl: u32,
    adaptive: bool,
) -> Result<()> {
    ensure!(!adaptive || snapshot.is_some(), "invalid_snapshot_ms");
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
    validate(c.idle_ms, c.snapshot_ms, c.ttl_s, c.adaptive_idle)?;
    Ok(c.snapshot_ms.is_some())
}

pub(super) fn saved(g: &Gate) -> Result<bool> {
    Ok(g.base.join(COMMIT).try_exists()?)
}

pub(super) fn last_activity(g: &Gate) -> Result<u64> {
    let mut time = [0; 8];
    File::open(g.base.join("agent.flight"))?.read_exact_at(&mut time, 0)?;
    Ok(u64::from_le_bytes(time))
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

// Verified in the private, locked jail. Check for replacement and in-place
// changes on every use. Never deserialize executable trust from a manifest.
#[derive(Default)]
pub(super) struct Cache {
    undo: Option<rollback::Undo>,
    // Verified bytes, pending atomic publication. Never launch against an
    // old work stamp, even if the last rename succeeded but dir sync failed.
    pending: Option<Value>,
    executables: Option<[Value; 2]>,
    root_image: Option<(Value, String)>,
    hints: Option<hints::Hints>,
}

impl Cache {
    // Sample after admission. Late touches can affect advice, never state.
    pub(super) fn after_wake(&mut self, slot: Slot, pid: u32, python: bool) {
        let path = Path::new(slot.root).join("memory");
        let deferred = hints::defer_python(python, self.hints.as_ref());
        if python {
            self.hints
                .get_or_insert_with(Default::default)
                .refresh(&path, pid);
        } else {
            self.hints
                .get_or_insert_with(|| hints::Hints::learn(&path, pid, false));
        }
        // For the experiment, let the guest fault in the remaining pages
        // on demand after the learned wake ranges have been requested.
        if deferred && !hints::NARROW_PYTHON {
            // The verified session is already available to the client. Keep
            // advice synchronous here so it cannot outlive the supervisor.
            hints::prefetch(&path, true, None);
        }
    }
    fn verify_tools(&mut self, base: &Path) -> Result<()> {
        let jailer = base.join("bin/jailer");
        let fc = base.join("bin/firecracker");
        let keys = [stamp(&jailer)?, stamp(&fc)?];
        if self.executables.as_ref() != Some(&keys) {
            pin(&jailer, JAILER)?;
            pin(&fc, FC)?;
            ensure!(
                keys == [stamp(&jailer)?, stamp(&fc)?],
                "VMM tools changed during verification"
            );
            self.executables = Some(keys);
        }
        Ok(())
    }

    fn root_digest(&mut self, path: &Path) -> Result<String> {
        let key = stamp(path)?;
        if let Some((old, digest)) = &self.root_image {
            ensure!(*old == key, "read-only root changed");
            return Ok(digest.clone());
        }
        let digest = fast_digest(path)?;
        ensure!(key == stamp(path)?, "root changed during verification");
        self.root_image = Some((key, digest.clone()));
        Ok(digest)
    }
}

fn fast_digest(path: &Path) -> Result<String> {
    let mut h = blake3::Hasher::new();
    h.update_reader(file(path)?)?;
    Ok(h.finalize().to_hex().to_string())
}

fn version(committed: &Value) -> Result<u64> {
    match committed["binding"]["version"].as_u64() {
        Some(v @ (1 | 2)) => Ok(v),
        _ => anyhow::bail!("unknown checkpoint version"),
    }
}

fn binding(g: &Gate, s: Slot, version: u64) -> Result<Value> {
    let root = Path::new(s.root);
    Ok(json!({
        "version":version,"slot":s.name,"name":g.lease.name,"generation":g.lease.generation,"config":g.lease.config,
        "host":fs::read_to_string("/proc/sys/kernel/random/boot_id")?.trim(),
        "memory":stamp(&root.join("memory"))?,"work":stamp(&root.join("work.ext4"))?,
        "root":stamp(&root.join("rootfs.ext4"))?,"state":sha(&root.join("state"))?,
        "identity":sha(&g.base.join("identity"))?,"firecracker":FC
    }))
}

fn manifest(g: &Gate, s: Slot, version: u64, cache: &mut Cache) -> Result<Value> {
    let root = Path::new(s.root);
    for name in ["state", "work.ext4", "rootfs.ext4"] {
        file(&root.join(name))?.sync_all()?;
    }
    let memory = file(&root.join("memory"))?;
    memory.sync_all()?;
    let work = root.join("work.ext4");
    let image = root.join("rootfs.ext4");
    let (mem, workspace, rootfs) = match version {
        1 => (
            sparse::legacy_digest(&memory, RAM)?,
            sha(&work)?,
            sha(&image)?,
        ),
        2 => (
            sparse::digest(&memory, RAM)?,
            match &cache.undo {
                Some(undo) => undo.digest(&work)?,
                None => fast_digest(&work)?,
            },
            cache.root_digest(&image)?,
        ),
        _ => anyhow::bail!("unknown checkpoint version"),
    };
    Ok(json!({"binding":binding(g,s,version)?,"memory":mem,"workspace":workspace,"rootfs":rootfs}))
}

fn publish(g: &Gate, data: &Value) -> Result<()> {
    let tmp = g.base.join("checkpoint.new");
    let mut out = recovery::create_staging(&tmp)?;
    let mut write = || -> Result<()> {
        out.write_all(&serde_json::to_vec(data)?)?;
        out.sync_all()?;
        fs::rename(&tmp, g.base.join(COMMIT))?;
        Ok(())
    };
    if let Err(e) = write() {
        fs::remove_file(tmp)?;
        return Err(e);
    }
    File::open(&g.base)?.sync_all()?;
    Ok(())
}

pub(super) enum SaveError {
    BeforeCapture(anyhow::Error),
    CaptureAttempted(anyhow::Error),
}

fn prepare(j: &Jail, g: &Gate, cache: &mut Cache) -> Result<File> {
    let flight = g.flight()?;
    g.admit(&g.lease.generation)?;
    let root = Path::new(j.slot.root);
    ensure!(transport::paused(root)?, "not paused");
    cache.verify_tools(&g.base)?;
    cache.undo = Some(rollback::Undo::capture(&g.base, &root.join("work.ext4"))?);
    recovery::prepare_park(j.slot, &j.lease)?;
    Ok(flight)
}

pub(super) fn save(j: &mut Jail, g: &Gate, cache: &mut Cache) -> Result<(), SaveError> {
    let _flight = prepare(j, g, cache).map_err(SaveError::BeforeCapture)?;
    capture(j, g, cache).map_err(|e| {
        cache.undo = None;
        let root = Path::new(j.slot.root);
        for path in [
            root.join("save-memory"),
            root.join("save-state"),
            g.base.join("checkpoint.new"),
        ] {
            if let Err(err) = fs::remove_file(&path)
                && err.kind() != std::io::ErrorKind::NotFound
            {
                eprintln!("Partial checkpoint cleanup {}: {err}", path.display());
            }
        }
        SaveError::CaptureAttempted(e)
    })
}

fn capture(j: &mut Jail, g: &Gate, cache: &mut Cache) -> Result<()> {
    let root = Path::new(j.slot.root);
    transport::snapshot(root)?;
    let next = root.join("save-memory");
    let ram = root.join("memory");
    if ram.try_exists()? {
        let delta = File::options().read(true).write(true).open(&next)?;
        sparse::merge(&file(&ram)?, &delta, RAM)?;
    }
    fs::rename(next, ram)?;
    fs::rename(root.join("save-state"), root.join("state"))?;
    let data = manifest(g, j.slot, 2, cache)?;
    File::open(root)?.sync_all()?;
    if let Err(error) = publish(g, &data) {
        // A successful rename followed by a failed directory sync is
        // visible but not yet durable. Reaping is safe only after rename.
        if !saved(g)? {
            return Err(error);
        }
        eprintln!("Checkpoint directory sync failed: {error:#}. Durability uncertain.");
    }
    j.reap()?;
    recovery::commit_park(j.slot, &j.lease)?;
    for name in ["memory", "state", "work.ext4", "rootfs.ext4"] {
        if let Err(e) = idle::shed_cache(&root.join(name)) {
            eprintln!("cache advice: {e:#}");
        }
    }
    Ok(())
}

fn load(j: &mut Jail, g: &Gate, cache: &mut Cache) -> Result<()> {
    let s = j.slot;
    let root = Path::new(s.root);
    g.admit(&g.lease.generation)?;
    let committed: Value = serde_json::from_slice(&fs::read(g.base.join(COMMIT))?)?;
    ensure!(
        committed["binding"] == binding(g, s, version(&committed)?)?,
        "snapshot integrity mismatch"
    );
    cache.verify_tools(&g.base)?;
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
    // Reserve a block before the guest can write. A proof is only valid
    // for the exact fully verified manifest, including the new disk stamp.
    recovery::prepare_park(s, &j.lease)?;
    let proof = File::options()
        .create(true)
        .truncate(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(g.base.join("rollback.proof"))?;
    proof.write_all_at(&[0; 32], 0)?;
    proof.sync_data()?;
    let queued = Instant::now();
    let permit = readers::acquire();
    let wait = queued.elapsed();
    g.admit(&g.lease.generation)?;
    let mut launch = || -> Result<()> {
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
        transport::restore(root)
    };
    let python = g.lease.config.runtime == "python";
    let startup = python && !hints::defer_python(python, cache.hints.as_ref());
    if python || cache.hints.is_some() {
        // Overlap advice with startup and load. Never leave a background
        // reader running past this restore or into a later checkpoint.
        thread::scope(|scope| {
            let _advice = thread::Builder::new().spawn_scoped(scope, || {
                hints::prefetch(&root.join("memory"), startup, cache.hints.as_ref());
            });
            launch()
        })?;
    } else {
        launch()?;
    }
    let fallback = permit.is_none();
    drop(permit);
    let loaded = queued.elapsed();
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
    eprintln!(
        "Restore queue_us={} load_us={} guest_us={} fallback={fallback}",
        wait.as_micros(),
        loaded.saturating_sub(wait).as_micros(),
        queued.elapsed().saturating_sub(loaded).as_micros()
    );
    Ok(())
}

pub(super) fn service(j: &mut Jail, g: &Gate, cache: &mut Cache) -> Result<()> {
    if !g.base.join(REQUEST).try_exists()? {
        return Ok(());
    }
    if let Some(data) = &cache.pending {
        // A failed publish can outlive the original request. Recheck every
        // backing file before retrying, even under continuous supervision.
        let verified = manifest(g, j.slot, version(data)?, &mut Cache::default());
        match verified {
            Ok(actual) if actual == *data => {}
            Ok(_) => {
                invalidate(j, g, cache)?;
                fs::remove_file(g.base.join(REQUEST))?;
                return Ok(());
            }
            Err(e) => {
                eprintln!("Cannot recheck pending rollback: {e:#}");
                fs::remove_file(g.base.join(REQUEST))?;
                return Ok(());
            }
        }
        if !publish_pending(g, cache) {
            fs::remove_file(g.base.join(REQUEST))?;
            return Ok(());
        }
    }
    let result = load(j, g, cache);
    if let Err(err) = result {
        let launched = j.child.is_some();
        j.reap()?;
        if launched {
            match rollback::repair(g, j.slot, cache) {
                Ok(data) => {
                    if let Some(ref verified) = data {
                        let proof = File::options()
                            .write(true)
                            .open(g.base.join("rollback.proof"))?;
                        proof.write_all_at(
                            blake3::hash(&serde_json::to_vec(verified)?).as_bytes(),
                            0,
                        )?;
                        proof.sync_data()?;
                    }
                    cache.pending = data;
                    publish_pending(g, cache);
                }
                Err(e) => {
                    eprintln!("Cannot restore original checkpoint: {e:#}");
                    invalidate(j, g, cache)?;
                }
            }
            recovery::commit_park(j.slot, &j.lease)?;
        } else if let Err(e) = recovery::record(j.slot, &j.lease, false, None) {
            eprintln!("Cannot refresh parked owner: {e:#}");
        }
        fs::remove_file(g.base.join(REQUEST))?;
        eprintln!("Restore failed: {err:#}");
        return Ok(());
    }
    cache.undo = None;
    fs::remove_file(g.base.join(REQUEST))?;
    fs::remove_file(g.base.join(COMMIT))?;
    j.lease.sync_all()?;
    fs::remove_file(g.base.join("agent.paused"))?;
    Ok(())
}

fn invalidate(j: &Jail, g: &Gate, cache: &mut Cache) -> Result<()> {
    fs::rename(g.base.join(COMMIT), g.base.join("restore.failed"))?;
    j.lease.sync_all()?;
    cache.undo = None;
    cache.pending = None;
    Ok(())
}

fn publish_pending(g: &Gate, cache: &mut Cache) -> bool {
    if let Some(data) = &cache.pending
        && let Err(e) = publish(g, data)
    {
        eprintln!("Deferring rollback manifest publication: {e:#}");
        g.defer("manifest_publication");
        return false;
    }
    if cache.pending.is_some() {
        g.defer("");
    }
    cache.pending = None;
    true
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
            ensure!(
                !next.base.join("restore.failed").try_exists()?,
                "restore_unrecoverable"
            );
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
    let mut timer = Timer::parked(&gate.lease);
    timer.cache.undo = Some(rollback::Undo::capture(
        &gate.base,
        &Path::new(slot.root).join("work.ext4"),
    )?);
    let actual = manifest(&gate, slot, version(&committed)?, &mut timer.cache)?;
    timer.cache.verify_tools(&gate.base)?;
    if actual != committed {
        let proof =
            fs::read(gate.base.join("rollback.proof")).context("snapshot integrity mismatch")?;
        let mut expected = committed;
        expected["binding"]["work"] = actual["binding"]["work"].clone();
        ensure!(
            expected == actual && proof == blake3::hash(&serde_json::to_vec(&actual)?).as_bytes(),
            "snapshot integrity mismatch"
        );
        publish(&gate, &actual)?;
        gate.defer("");
    }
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
    let mut watcher = None;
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
        if j.child.is_some() {
            thread::sleep(Duration::from_millis(25));
        } else {
            let watch = watcher.get_or_insert_with(|| wait::Watch::open(base).ok());
            if watch.as_mut().is_none_or(|w| w.wait(base).is_err()) {
                // Environments with inotify disabled can still restore.
                thread::sleep(Duration::from_millis(5));
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_and_current_bindings_are_explicit() {
        for n in [1, 2] {
            assert_eq!(version(&json!({"binding":{"version":n}})).unwrap(), n);
        }
        for v in [
            json!({}),
            json!({"binding":{"version":3}}),
            json!({"binding":{"version":"2"}}),
        ] {
            assert!(version(&v).is_err());
        }
    }

    #[test]
    fn changed_inputs_invalidate_cached_verification() -> Result<()> {
        let base = std::env::temp_dir().join(format!("pr-pin-{}", std::process::id()));
        fs::create_dir(&base)?;
        fs::create_dir(base.join("bin"))?;
        let root = base.join("root");
        fs::write(&root, b"abcd")?;
        let mut cache = Cache::default();
        assert_eq!(
            cache.root_digest(&root)?,
            blake3::hash(b"abcd").to_hex().to_string()
        );
        fs::write(base.join("new"), b"efgh")?;
        fs::rename(base.join("new"), &root)?;
        assert!(cache.root_digest(&root).is_err());
        let jailer = base.join("bin/jailer");
        let fc = base.join("bin/firecracker");
        fs::write(&jailer, b"stub")?;
        fs::write(&fc, b"stub")?;
        assert!(cache.verify_tools(&base).is_err());
        cache.executables = Some([stamp(&jailer)?, stamp(&fc)?]);
        cache.verify_tools(&base)?;
        fs::write(&fc, b"changed")?;
        assert!(cache.verify_tools(&base).is_err());
        fs::remove_dir_all(base)?;
        Ok(())
    }
}
