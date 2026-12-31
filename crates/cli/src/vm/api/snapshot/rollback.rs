//! Keep a private, sparse undo copy while parked. It is never visible to
//! Firecracker. Reattachment rebuilds it from the verified parked workspace.
use super::{Cache, Gate, Slot, binding, file, manifest, stamp, version};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    fs::File,
    os::unix::fs::{FileExt, OpenOptionsExt},
    path::Path,
};

const CHUNK: usize = 64 * 1024;

pub(super) struct Undo {
    disk: File,
    original: Value,
    digest: String,
}

impl Undo {
    pub(super) fn capture(base: &Path, work: &Path) -> Result<Self> {
        let original = stamp(work)?;
        let source = file(work)?;
        let len = source.metadata()?.len();
        ensure!(len == 64 * 1024 * 1024, "invalid workspace length");
        let disk = File::options()
            .read(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_TMPFILE)
            .open(base)?;
        disk.set_len(len)?;
        let mut buf = vec![0; CHUNK];
        let mut hash = blake3::Hasher::new();
        for off in (0..len).step_by(CHUNK) {
            source.read_exact_at(&mut buf, off)?;
            hash.update(&buf);
            if buf != [0; CHUNK] {
                disk.write_all_at(&buf, off)?;
            }
        }
        disk.sync_data()?;
        // SAFETY: this is a live private file. Cache eviction is advisory.
        unsafe {
            libc::posix_fadvise(
                std::os::fd::AsRawFd::as_raw_fd(&disk),
                0,
                0,
                libc::POSIX_FADV_DONTNEED,
            )
        };
        ensure!(stamp(work)? == original, "workspace changed during capture");
        Ok(Self {
            disk,
            original,
            digest: hash.finalize().to_hex().to_string(),
        })
    }

    pub(super) fn digest(&self, work: &Path) -> Result<String> {
        ensure!(
            stamp(work)? == self.original,
            "workspace changed during save"
        );
        Ok(self.digest.clone())
    }

    fn repair(&self, work: &Path) -> Result<()> {
        let current = stamp(work)?;
        for i in 0..3 {
            ensure!(
                current[i] == self.original[i],
                "workspace replaced or resized"
            );
        }
        let target = File::options().read(true).write(true).open(work)?;
        let mut before = vec![0; CHUNK];
        let mut after = vec![0; CHUNK];
        for off in (0..self.disk.metadata()?.len()).step_by(CHUNK) {
            self.disk.read_exact_at(&mut before, off)?;
            target.read_exact_at(&mut after, off)?;
            if before != after {
                target.write_all_at(&before, off)?;
            }
        }
        target.sync_all()?;
        Ok(())
    }
}

// Only called after reaping a VMM launched from a verified checkpoint.
// Never bless changed data by simply refreshing a timestamp.
pub(super) fn repair(g: &Gate, s: Slot, cache: &mut Cache) -> Result<()> {
    let mut committed: Value = serde_json::from_slice(&std::fs::read(g.base.join(super::COMMIT))?)?;
    let v = version(&committed)?;
    let current = binding(g, s, v)?;
    let work = Path::new(s.root).join("work.ext4");
    if current["work"] == committed["binding"]["work"] {
        ensure!(current == committed["binding"], "snapshot changed");
        return Ok(());
    }
    let undo = cache.undo.as_mut().context("missing workspace undo")?;
    ensure!(
        undo.original == committed["binding"]["work"],
        "wrong workspace undo"
    );
    undo.repair(&work)?;
    let updated = stamp(&work)?;
    committed["binding"]["work"] = updated.clone();
    // Fresh cache forces a full rehash, including work, RAM and rootfs.
    ensure!(
        manifest(g, s, v, &mut Cache::default())? == committed,
        "rollback integrity mismatch"
    );
    super::publish(g, &committed)?;
    undo.original = updated;
    Ok(())
}

#[test]
fn undo_restores_zeroes_and_rejects_replacement() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("pr-undo-{}", std::process::id()));
    std::fs::create_dir(&dir)?;
    let work = dir.join("disk");
    let f = File::create_new(&work)?;
    f.set_len(64 * 1024 * 1024)?;
    f.write_all_at(b"original", 1024)?;
    let undo = Undo::capture(&dir, &work)?;
    assert_eq!(undo.digest(&work)?, super::fast_digest(&work)?);
    f.write_all_at(b"modified", 1024)?;
    f.write_all_at(b"new data", 500000)?;
    undo.repair(&work)?;
    assert_eq!(undo.digest, super::fast_digest(&work)?);
    std::fs::remove_file(&work)?;
    File::create_new(&work)?.set_len(64 * 1024 * 1024)?;
    assert!(undo.repair(&work).is_err());
    std::fs::remove_dir_all(dir)?;
    Ok(())
}
