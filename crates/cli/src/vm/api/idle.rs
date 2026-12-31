//! In-place suspension keeps the VMM, guest RAM, vsock identity and job cache.
//! Only the locked, pinned directory of this generation may receive transitions.
use super::{
    super::{Slot, Work, job},
    lease::{Gate, now},
};
use crate::transport;
use anyhow::{Result, ensure};
use pr_protocol::Outcome;
use std::{
    fs::{self, File, TryLockError},
    os::{fd::AsRawFd, unix::fs::FileExt},
    path::{Path, PathBuf},
    time::Instant,
};

pub(super) fn validate(ms: u64, ttl: u32) -> Result<()> {
    ensure!(
        (250..u64::from(ttl) * 1000).contains(&ms),
        "invalid_idle_ms"
    );
    Ok(())
}

pub(super) fn touch(f: &File) -> Result<()> {
    f.write_all_at(&now()?.to_le_bytes(), 0)?;
    Ok(())
}

fn root(gate: &Gate, slot: Slot) -> PathBuf {
    gate.base.join(
        Path::new(slot.root)
            .strip_prefix(slot.base)
            .expect("fixed jail root"),
    )
}

pub(super) fn marked(gate: &Gate) -> Result<bool> {
    Ok(gate.base.join("agent.paused").try_exists()?)
}

pub(super) fn shed_cache(path: &Path) -> Result<()> {
    let file = File::open(path)?;
    file.sync_data()?;
    // SAFETY: advise only this private, opened backing file. The kernel may
    // retain dirty or mapped pages. Never issue a host-wide cache operation.
    let err = unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
    if err != 0 {
        return Err(std::io::Error::from_raw_os_error(err).into());
    }
    Ok(())
}

pub(super) fn suspend(gate: &Gate, slot: Slot) -> Result<()> {
    ensure!(gate.lease.config.idle_ms.is_some(), "idle_disabled");
    let root = root(gate, slot);
    if marked(gate)? {
        if transport::paused(&root)? {
            return Ok(());
        }
        // An interrupted pause/resume may have left intent on a running VM.
        wake(gate, slot)?;
    }
    let status = job(&root, &gate.lease.generation, Work::Status)?;
    ensure!(status.state == "ok" && status.active.is_none(), "busy");
    gate.admit(&gate.lease.generation)?;
    // Intent precedes the mutation. A reconnect checks actual VMM state, then
    // confirms the boot ID over a new vsock before clearing this marker.
    let marker = File::create_new(gate.base.join("agent.paused"))?;
    if gate.lease.config.snapshot_ms.is_some() {
        // Best effort. A telemetry failure must not block suspension.
        let _ = marker.write_all_at(&[b' '; 32], 0);
    }
    if let Err(e) = transport::pause(&root, true) {
        wake(gate, slot)?;
        return Err(e);
    }
    Ok(())
}

// The supervisor owns the jail through this operation. Trim the initial
// private copies once. A concurrent wake can safely race advisory eviction:
// Linux keeps dirty/mapped pages and the files themselves remain intact.
pub(super) fn shed_boot_cache(slot: Slot) {
    let root = Path::new(slot.root);
    for disk in ["vmlinux", "rootfs.ext4", "work.ext4"] {
        if let Err(e) = shed_cache(&root.join(disk)) {
            eprintln!("Cache advice for {disk} failed: {e:#}");
        }
    }
}

pub(super) fn wake(gate: &Gate, slot: Slot) -> Result<Option<(Outcome, u64)>> {
    if !marked(gate)? {
        return Ok(None);
    }
    let start = Instant::now();
    let root = root(gate, slot);
    if transport::paused(&root)? {
        transport::pause(&root, false)?;
    }
    let status = job(&root, &gate.lease.generation, Work::Status)?;
    ensure!(status.state == "ok", "resume_unverified");
    fs::remove_file(gate.base.join("agent.paused"))?;
    Ok(Some((status, start.elapsed().as_micros() as u64)))
}

pub(super) fn tick(gate: &Gate, slot: Slot, delay: u64) -> Result<u64> {
    if marked(gate)? || gate.base.join("stopping").try_exists()? {
        return Ok(250);
    }
    let f = File::open(gate.base.join("agent.flight"))?;
    match f.try_lock() {
        Err(TryLockError::WouldBlock) => return Ok(50),
        Err(TryLockError::Error(e)) => return Err(e.into()),
        Ok(()) => {}
    }
    let mut bytes = [0; 8];
    f.read_exact_at(&mut bytes, 0)?;
    let left = u64::from_le_bytes(bytes)
        .saturating_add(delay)
        .saturating_sub(now()?);
    if left > 0 {
        return Ok(left);
    }
    suspend(gate, slot)?;
    Ok(250)
}
