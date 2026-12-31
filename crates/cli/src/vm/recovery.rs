//! A held directory lock represents the supervisor lifetime. Only a matching
//! root-owned manifest in the very same directory can authorize stale cleanup.
use super::{Slot, sessions};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, TryLockError},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::Path,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Owner {
    version: u8,
    slot: String,
    dev: u64,
    ino: u64,
    host_boot: String,
    supervisor: u32,
    launching: bool,
    vmm: Option<(u32, u64)>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    owner: Owner,
    checksum: String,
}
fn checksum(o: &Owner) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(o)?)))
}

fn boot() -> Result<String> {
    Ok(fs::read_to_string("/proc/sys/kernel/random/boot_id")?
        .trim()
        .to_owned())
}

fn started(pid: u32) -> Result<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat"))?;
    parse_start(&stat)
}

fn parse_start(stat: &str) -> Result<u64> {
    Ok(stat
        .rsplit_once(')')
        .and_then(|(_, s)| s.split_whitespace().nth(19))
        .context("invalid process identity")?
        .parse()?)
}

pub(super) fn record(slot: Slot, dir: &File, launching: bool, pid: Option<u32>) -> Result<()> {
    stage(slot, dir, launching, pid, "owner.new")?;
    commit_owner(slot, dir, "owner.new")
}

// Allocate and sync the parked record while the old owner is still valid.
// Only publish after the VMM is reaped, even if capture filled the volume.
pub(super) fn prepare_park(slot: Slot, dir: &File) -> Result<()> {
    stage(slot, dir, false, None, "owner.park")
}

// Only for unpublished staging names under the exclusive session lock.
// A killed writer may leave partial bytes. Never follow or reuse its inode.
pub(super) fn create_staging(path: &Path) -> io::Result<File> {
    match File::create_new(path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            fs::remove_file(path)?;
            File::create_new(path)
        }
        result => result,
    }
}

pub(super) fn commit_park(slot: Slot, dir: &File) -> Result<()> {
    commit_owner(slot, dir, "owner.park")
}

fn commit_owner(slot: Slot, dir: &File, name: &str) -> Result<()> {
    let base = Path::new(slot.base);
    let tmp = base.join(name);
    if let Err(e) = fs::rename(&tmp, base.join("owner.json")) {
        if name == "owner.new" {
            fs::remove_file(tmp)?;
        }
        return Err(e.into());
    }
    if let Err(e) = dir.sync_all() {
        eprintln!("Owner directory sync failed: {e}. Durability uncertain even if retry succeeds.");
        dir.sync_all()?;
    }
    Ok(())
}

fn stage(slot: Slot, dir: &File, launching: bool, pid: Option<u32>, name: &str) -> Result<()> {
    let meta = dir.metadata()?;
    let owner = Owner {
        version: 1,
        slot: slot.name.into(),
        dev: meta.dev(),
        ino: meta.ino(),
        host_boot: boot()?,
        supervisor: std::process::id(),
        launching,
        vmm: match pid {
            Some(id) => Some((id, started(id)?)),
            None => None,
        },
    };
    let base = Path::new(slot.base);
    let tmp = base.join(name);
    let mut file = create_staging(&tmp)?;
    let data = serde_json::to_vec(&Record {
        checksum: checksum(&owner)?,
        owner,
    })?;
    if let Err(e) = file.write_all(&data).and_then(|_| file.sync_all()) {
        fs::remove_file(tmp)?;
        return Err(e.into());
    }
    Ok(())
}

pub(super) fn free_space() -> Result<(u64, u64)> {
    let mut v = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: the buffer is valid for statvfs and only read on success.
    let v = unsafe {
        if libc::statvfs(c"/srv".as_ptr(), v.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error().into());
        }
        v.assume_init()
    };
    Ok((v.f_bavail.saturating_mul(v.f_frsize), v.f_favail))
}

pub(super) fn reserve_space() -> Result<()> {
    let (bytes, inodes) = free_space()?;
    ensure!(
        bytes >= 768 * 1024 * 1024 && inodes >= 64,
        "insufficient jail space in /srv (need 768 MiB and 64 free inodes)"
    );
    Ok(())
}

fn directory(slot: Slot) -> Result<File> {
    let dir = File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(slot.base)?;
    let meta = dir.metadata()?;
    ensure!(
        meta.uid() == 0 && meta.mode() & 0o7777 == 0o700,
        "unexpected jail ownership or permissions"
    );
    Ok(dir)
}

fn verify(owner: &Owner, slot: &str, dev: u64, ino: u64) -> Result<()> {
    ensure!(
        owner.version == 1
            && owner.slot == slot
            && (owner.dev, owner.ino) == (dev, ino)
            && owner.supervisor > 1
            && owner.host_boot.len() == 36
            && owner
                .host_boot
                .bytes()
                .enumerate()
                .all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) {
                    c == b'-'
                } else {
                    c.is_ascii_hexdigit()
                })
            && owner
                .vmm
                .is_none_or(|(pid, ticks)| pid > 1 && pid != owner.supervisor && ticks > 0)
            && !(owner.launching && owner.vmm.is_some()),
        "foreign or corrupt session record"
    );
    Ok(())
}

fn read_owner(slot: Slot, dir: &File) -> Result<Owner> {
    let meta = dir.metadata()?;
    let mut data = Vec::new();
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(Path::new(slot.base).join("owner.json"))
        .context("no M16 ownership record; refusing recovery")?;
    let m = file.metadata()?;
    ensure!(
        m.is_file() && m.uid() == 0 && m.nlink() == 1 && m.mode() & 0o022 == 0 && m.len() <= 1024,
        "untrusted session record"
    );
    file.take(1024).read_to_end(&mut data)?;
    let Record {
        owner,
        checksum: stored,
    } = serde_json::from_slice(&data)?;
    ensure!(stored == checksum(&owner)?, "corrupt ownership record");
    verify(&owner, slot.name, meta.dev(), meta.ino())?;
    Ok(owner)
}

pub(super) fn abandoned(slot: Slot) -> Result<bool> {
    let dir = directory(slot)?;
    let owner = read_owner(slot, &dir)?;
    match dir.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => {
            // Recovery also takes the lock. Require a matching supervisor process.
            let current = owner.host_boot == boot()?
                && Path::new(&format!("/proc/{}", owner.supervisor)).exists();
            Ok(!current)
        }
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

fn has_mount(table: &str, base: &str) -> bool {
    table
        .lines()
        .filter_map(|l| l.split_whitespace().nth(4))
        .any(|p| p == base || p.strip_prefix(base).is_some_and(|s| s.starts_with('/')))
}

// Never send a signal to a bare PID. Verify start time, the slot's reserved
// UID and the actual open work disk before stopping a surviving foreground VMM.
fn orphan(slot: Slot, pid: u32, ticks: u64) -> Result<Option<File>> {
    ensure!(pid > 1, "invalid VMM identity");
    // SAFETY: successful pidfd_open returns an owned descriptor.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        let e = io::Error::last_os_error();
        if e.raw_os_error() == Some(libc::ESRCH) {
            return Ok(None);
        }
        return Err(e.into());
    }
    // SAFETY: nonnegative syscall result is a fresh fd.
    let handle = unsafe { File::from_raw_fd(fd as i32) };
    let proc = format!("/proc/{pid}");
    ensure!(
        started(pid)? == ticks && fs::metadata(&proc)?.uid() == slot.uid,
        "process identity changed; refusing to signal or delete"
    );
    let disk = fs::symlink_metadata(Path::new(slot.root).join("work.ext4"))?;
    ensure!(
        disk.is_file()
            && disk.uid() == slot.uid
            && fs::read_dir(format!("{proc}/fd"))?
                .flatten()
                .any(|fd| fs::metadata(fd.path())
                    .is_ok_and(|m| m.dev() == disk.dev() && m.ino() == disk.ino())),
        "cannot verify orphan's work disk"
    );
    Ok(Some(handle))
}

fn stop(handle: &File) -> Result<()> {
    // SAFETY: pidfd is owned and live, no siginfo is passed. poll receives one fd.
    unsafe {
        if libc::syscall(
            libc::SYS_pidfd_send_signal,
            handle.as_raw_fd(),
            libc::SIGKILL,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        ) != 0
        {
            return Err(io::Error::last_os_error().into());
        }
        let mut p = libc::pollfd {
            fd: handle.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        ensure!(
            libc::poll(&mut p, 1, 4000) == 1 && p.revents & libc::POLLIN != 0,
            "VMM exit not confirmed"
        );
    }
    Ok(())
}

pub(super) fn resume(id: &str) -> Result<()> {
    let slot = sessions::resolve(id)?;
    let dir = directory(slot)?;
    dir.try_lock()
        .context("live supervisor or recovery in progress")?;
    let owner = read_owner(slot, &dir)?;
    ensure!(sessions::resolve(id)?.name == slot.name, "session changed");
    ensure!(
        !has_mount(&fs::read_to_string("/proc/self/mountinfo")?, slot.base),
        "mount in jail"
    );
    ensure!(
        owner.host_boot == boot()? && !owner.launching && owner.vmm.is_none(),
        "requires parked checkpoint on current host boot"
    );
    super::api::resume(slot, dir)
}

pub(super) fn recover(id: &str, discard: bool) -> Result<()> {
    checked_recover(id, discard, None)
}

pub(super) fn checked_recover(id: &str, discard: bool, generation: Option<&str>) -> Result<()> {
    let slot = sessions::resolve(id)?;
    let dir = directory(slot)?;
    match dir.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => bail!("live supervisor or recovery in progress"),
        Err(TryLockError::Error(e)) => return Err(e.into()),
    }
    let owner = read_owner(slot, &dir)?;
    ensure!(sessions::resolve(id)?.name == slot.name, "session changed");
    if let Some(expected) = generation {
        let saved: pr_protocol::Reply =
            serde_json::from_slice(&fs::read(Path::new(slot.base).join("identity"))?)?;
        ensure!(saved.boot_id == expected, "stale generation");
    }
    let current = owner.host_boot == boot()?;
    ensure!(
        !current || !owner.launching,
        "incomplete VMM registration; manual inspection required"
    );
    ensure!(
        !has_mount(&fs::read_to_string("/proc/self/mountinfo")?, slot.base),
        "mount in jail; refusing cleanup"
    );
    let vmm = match owner.vmm {
        Some((pid, ticks)) if current => orphan(slot, pid, ticks)?,
        _ => None,
    };
    if !discard {
        println!(
            "Abandoned {id} ({}) with {} live VMM. Run recover {id} --discard to stop it and discard the private disk.",
            slot.name,
            usize::from(vmm.is_some())
        );
        return Ok(());
    }
    if let Some(handle) = vmm {
        stop(&handle)?;
    }
    remove(slot, &dir)?;
    println!(
        "Recovered {} by discarding abandoned session {id}",
        slot.name
    );
    Ok(())
}

pub(super) fn remove(slot: Slot, dir: &File) -> Result<()> {
    let meta = dir.metadata()?;
    let actual = fs::symlink_metadata(slot.base)?;
    ensure!(
        actual.is_dir() && (actual.dev(), actual.ino()) == (meta.dev(), meta.ino()),
        "session directory changed"
    );
    ensure!(
        !has_mount(&fs::read_to_string("/proc/self/mountinfo")?, slot.base),
        "mount in jail; refusing cleanup"
    );
    fs::remove_dir_all(slot.base)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ownership_binds_slot_and_directory() {
        let mut owner = Owner {
            version: 1,
            slot: "m1".into(),
            dev: 9,
            ino: 15,
            supervisor: 1234,
            host_boot: "1281cf99-90b3-4871-a5d3-917cb058ffda".into(),
            launching: false,
            vmm: Some((1235, 123)),
        };
        verify(&owner, "m1", 9, 15).unwrap();
        for (s, d, i) in [("m2", 9, 15), ("m1", 8, 15), ("m1", 9, 14)] {
            assert!(verify(&owner, s, d, i).is_err());
        }
        owner.host_boot = "x".repeat(36);
        assert!(verify(&owner, "m1", 9, 15).is_err());
        owner.host_boot = boot().unwrap();
        owner.vmm = Some((1234, 0));
        assert!(verify(&owner, "m1", 9, 15).is_err());
        owner.launching = true;
        assert!(verify(&owner, "m1", 9, 15).is_err());
    }
    #[test]
    fn rejects_nested_mounts_and_parses_start_time() {
        let table = "1 2 0:1 / /srv/pageroost-m1/firecracker rw";
        assert!(has_mount(table, "/srv/pageroost-m1"));
        assert!(!has_mount(table, "/srv/pageroost-m"));
        let stat = format!("17 (a name) )) S {} 853 9", "0 ".repeat(18));
        assert_eq!(parse_start(&stat).unwrap(), 853);
    }
}
