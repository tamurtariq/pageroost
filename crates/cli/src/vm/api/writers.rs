//! Cross-supervisor admission for idle checkpoint writes only.
//! Never wait for a permit while holding the session gate.
use anyhow::{Result, ensure};
use std::{
    fs::{self, File, TryLockError},
    io,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path},
};

const MAX: usize = 4;
const DEFAULT: usize = 2;
const MIB: u64 = 1024 * 1024;

// Conservative estimates from the M24 file-backed peaks. Even when the
// cgroup is full one save must be able to release a paused VMM.
fn capacity(bytes: Option<u64>) -> usize {
    let budget = bytes.unwrap_or_default().saturating_sub(128 * MIB);
    (budget / (256 * MIB)).clamp(1, MAX as u64) as usize
}

fn headroom(root: &Path, group: &Path, mut available: u64) -> Option<u64> {
    if !group
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
    {
        return None;
    }
    let mut dir = root.join(group);
    while dir != root {
        match fs::read_to_string(dir.join("memory.max")) {
            Ok(max) if max.trim() == "max" => {}
            Ok(max) => {
                let limit = max.trim().parse::<u64>().ok()?;
                let charge = fs::read_to_string(dir.join("memory.current")).ok()?;
                available = available.min(limit.saturating_sub(charge.trim().parse().ok()?));
            }
            // Controller disabled at this level. Check the parent too.
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
        dir.pop();
    }
    Some(available)
}

pub(super) fn group() -> Option<std::path::PathBuf> {
    let groups = fs::read_to_string("/proc/self/cgroup").ok()?;
    let group = groups.lines().find_map(|line| line.strip_prefix("0::/"))?;
    let path = Path::new(group);
    path.components()
        .all(|c| matches!(c, Component::Normal(_)))
        .then(|| path.to_owned())
}

pub(super) fn available() -> Option<u64> {
    let mem = fs::read_to_string("/proc/meminfo").ok()?;
    let kib = mem
        .lines()
        .find_map(|line| line.strip_prefix("MemAvailable:"))?
        .split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()?;
    headroom(
        Path::new("/sys/fs/cgroup"),
        &group()?,
        kib.checked_mul(1024)?,
    )
}

pub(super) fn lock(path: &Path) -> Result<Option<File>> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    ensure!(file.metadata()?.is_file(), "invalid checkpoint lock");
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

// The previous RAM file is already charged. A merged diff may allocate
// all guest RAM, plus a workspace undo and room for state and metadata.
const SAVE_BYTES: u64 = super::snapshot::RAM + (64 + 16) * MIB;

#[derive(Debug)]
pub(super) struct InsufficientSpace(u64);
impl std::fmt::Display for InsufficientSpace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "insufficient checkpoint space in /srv (need {} MiB and 64 inodes per writer)",
            self.0.div_ceil(MIB)
        )
    }
}
impl std::error::Error for InsufficientSpace {}

fn estimate(previous: u64, status: &str) -> Option<u64> {
    let kib = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))?
            .trim()
            .strip_suffix(" kB")?
            .trim()
            .parse::<u64>()
            .ok()?
            .checked_mul(1024)
    };
    let footprint = kib("VmRSS:")?.checked_add(kib("VmSwap:")?)?;
    // Count the old extents to be merged and allow twice the paused VMM
    // footprint for new pages. Never assume a tiny first image.
    let ram = previous
        .saturating_add(footprint.saturating_mul(2))
        .clamp(256 * MIB, super::snapshot::RAM);
    Some(ram + (64 + 16) * MIB)
}

fn budget(jail: &super::super::Jail) -> Option<u64> {
    let pid = jail.child.as_ref()?.id();
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let previous = match Path::new(jail.slot.root).join("memory").metadata() {
        Ok(meta) => meta.blocks().checked_mul(512)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
        Err(_) => return None,
    };
    estimate(previous, &status)
}

fn reserve(
    dir: &Path,
    limit: usize,
    needed: u64,
    space: impl FnOnce() -> Result<(u64, u64)>,
) -> Result<Option<File>> {
    // Serialize only the scan. Count higher slots too when headroom drops.
    let Some(_scan) = lock(&dir.join("pageroost-checkpoint.lock"))? else {
        return Ok(None);
    };
    let mut busy = 0;
    let mut permit = None;
    for i in 0..MAX {
        match lock(&dir.join(format!("pageroost-checkpoint-{i}.lock")))? {
            Some(f) if permit.is_none() => permit = Some(f),
            Some(_) => {}
            None => {
                busy += 1;
                if busy >= limit {
                    return Ok(None);
                }
            }
        }
    }
    // Keep the scan lock across statvfs so two new writers cannot budget
    // the same space. Conservatively count the full size of active writes.
    let (bytes, inodes) = space()?;
    let writers = busy as u64 + 1;
    let total = SAVE_BYTES * busy as u64 + needed;
    ensure!(
        bytes >= total && inodes >= 64 * writers,
        InsufficientSpace(total)
    );
    Ok(permit)
}

pub(super) fn acquire(jail: &super::super::Jail) -> Result<Option<File>> {
    // Only the trusted supervisor environment can override the default.
    let ceiling = std::env::var("PAGEROOST_CHECKPOINT_WRITERS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(DEFAULT)
        .clamp(1, MAX);
    reserve(
        Path::new("/run"),
        capacity(available()).min(ceiling),
        budget(jail).unwrap_or(SAVE_BYTES),
        super::super::recovery::free_space,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_budget() {
        for (space, count) in [(0, 1), (639, 1), (640, 2), (896, 3), (1152, 4), (8192, 4)] {
            assert_eq!(capacity(Some(space * MIB)), count);
        }
        assert_eq!(capacity(None), 1);
    }

    #[test]
    fn parent_charge_and_host_both_constrain_children() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("pr-budget-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let parent = dir.join("fleet");
        fs::create_dir(&parent)?;
        fs::create_dir(parent.join("vm"))?;
        fs::write(parent.join("vm/memory.max"), "max\n")?;
        fs::write(parent.join("memory.max"), "2000")?;
        fs::write(parent.join("memory.current"), "1400")?;
        let child = Path::new("fleet/vm");
        assert_eq!(headroom(&dir, child, 1100), Some(600));
        assert_eq!(headroom(&dir, child, 120), Some(120));
        fs::write(parent.join("memory.current"), "2100")?;
        assert_eq!(headroom(&dir, child, 1100), Some(0));
        assert_eq!(headroom(&dir, Path::new("../other"), 1100), None);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn shrinking_limit_counts_surviving_writers() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("pr-writers-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let reserve =
            |dir: &Path, limit| super::reserve(dir, limit, SAVE_BYTES, || Ok((u64::MAX, 1024)));
        let a = reserve(&dir, 2)?.unwrap();
        let b = reserve(&dir, 2)?.unwrap();
        assert!(reserve(&dir, 2)?.is_none());
        drop(a);
        assert!(reserve(&dir, 1)?.is_none());
        drop(b);
        assert!(reserve(&dir, 1)?.is_some());
        let scan = lock(&dir.join("pageroost-checkpoint.lock"))?.unwrap();
        assert!(reserve(&dir, 4)?.is_none());
        drop(scan);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn temporary_shortage_and_other_writers_are_rechecked() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("pr-space-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let attempt = |bytes, inodes| reserve(&dir, 2, SAVE_BYTES, || Ok((bytes, inodes)));
        assert!(attempt(SAVE_BYTES - 1, 64).is_err());
        let first = attempt(SAVE_BYTES, 64)?.unwrap();
        assert!(reserve(&dir, 2, 336 * MIB, || Ok((SAVE_BYTES + 335 * MIB, 128))).is_err());
        assert!(attempt(2 * SAVE_BYTES - 1, 128).is_err());
        assert!(attempt(2 * SAVE_BYTES, 127).is_err());
        assert!(attempt(2 * SAVE_BYTES, 128)?.is_some());
        drop(first);
        assert!(attempt(SAVE_BYTES, 64)?.is_some());
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn sparse_estimate_counts_previous_pages_swap_and_growth() {
        let small = "VmRSS: 81920 kB\nVmSwap: 0 kB";
        assert_eq!(estimate(0, small), Some(336 * MIB));
        assert_eq!(estimate(160 * MIB, small), Some(400 * MIB));
        assert_eq!(
            estimate(0, "VmRSS: 81920 kB\nVmSwap: 131072 kB"),
            Some(496 * MIB)
        );
        assert_eq!(
            estimate(super::super::snapshot::RAM, small),
            Some(SAVE_BYTES)
        );
        assert_eq!(estimate(0, "VmRSS: 1 kB"), None);
    }
}
