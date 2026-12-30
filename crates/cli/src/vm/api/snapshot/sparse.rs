//! Firecracker marks changed pages with data extents (including zero writes).
//! A delta is never loaded on its own unless the base was zeroed boot RAM.
use anyhow::{Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io,
    ops::Range,
    os::{fd::AsRawFd, unix::fs::FileExt},
};

fn seek(file: &File, start: u64, kind: i32) -> io::Result<u64> {
    // SAFETY: the descriptor stays open, and all data I/O uses explicit offsets.
    let at = unsafe { libc::lseek(file.as_raw_fd(), start as i64, kind) };
    if at < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(at as u64)
    }
}

fn extents(file: &File, len: u64) -> Result<Vec<Range<u64>>> {
    ensure!(file.metadata()?.len() == len, "wrong RAM size");
    let mut out = Vec::new();
    let mut at = 0;
    while at < len {
        let start = match seek(file, at, libc::SEEK_DATA) {
            Err(e) if e.raw_os_error() == Some(libc::ENXIO) => break,
            r => r?,
        };
        let end = seek(file, start, libc::SEEK_HOLE)?;
        ensure!(
            at <= start && start < end && end <= len && start % 4096 == 0 && end % 4096 == 0,
            "invalid RAM extents"
        );
        out.push(start..end);
        at = end;
    }
    Ok(out)
}

fn visit(
    file: &File,
    range: Range<u64>,
    mut f: impl FnMut(u64, &[u8]) -> io::Result<()>,
) -> Result<()> {
    let mut buf = [0u8; 65536];
    let mut at = range.start;
    while at < range.end {
        let n = buf.len().min((range.end - at) as usize);
        file.read_exact_at(&mut buf[..n], at)?;
        f(at, &buf[..n])?;
        at += n as u64;
    }
    Ok(())
}

pub(super) fn merge(previous: &File, delta: &File, len: u64) -> Result<()> {
    // Freeze the hole map before filling it. Never write to a live MAP_PRIVATE backing.
    delta.sync_all()?;
    let changes = extents(delta, len)?;
    let mut i = 0;
    for range in extents(previous, len)? {
        let mut at = range.start;
        while at < range.end {
            while i < changes.len() && changes[i].end <= at {
                i += 1;
            }
            let end = changes.get(i).map_or(range.end, |r| r.start.min(range.end));
            if end > at {
                visit(previous, at..end, |off, data| delta.write_all_at(data, off))?;
                at = end;
            } else {
                at = changes[i].end;
            }
        }
    }
    delta.sync_all()?;
    Ok(())
}

pub(super) fn digest(file: &File, len: u64) -> Result<String> {
    let mut h = Sha256::new();
    h.update(len.to_le_bytes());
    let ranges = extents(file, len)?;
    ensure!(!ranges.is_empty(), "empty RAM snapshot");
    for r in ranges {
        h.update(r.start.to_le_bytes());
        h.update(r.end.to_le_bytes());
        visit(file, r, |_, bytes| {
            h.update(bytes);
            Ok(())
        })?;
    }
    Ok(format!("{:x}", h.finalize()))
}

#[test]
fn fills_only_holes_and_preserves_dirty_zeroes() -> Result<()> {
    let tmp = std::env::temp_dir().join(format!("pr-ram-{}", std::process::id()));
    let create = || -> Result<File> {
        let f = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        std::fs::remove_file(&tmp)?;
        f.set_len(4096 * 8)?;
        Ok(f)
    };
    let base = create()?;
    let delta = create()?;
    assert!(digest(&delta, 8 * 4096).is_err());
    for i in [0, 1, 2, 4, 6, 7] {
        base.write_all_at(&[42; 4096], i * 4096)?;
    }
    base.sync_all()?;
    delta.write_all_at(&[0; 4096], 4096)?;
    delta.write_all_at(&[7; 4096 * 4], 3 * 4096)?;
    merge(&base, &delta, 4096 * 8)?;
    let mut bytes = [0; 4096];
    for (i, n) in [42, 0, 42, 7, 7, 7, 7, 42].into_iter().enumerate() {
        delta.read_exact_at(&mut bytes, (i * 4096) as u64)?;
        assert_eq!(bytes, [n; 4096]);
    }
    let expected = digest(&delta, 8 * 4096)?;
    delta.write_all_at(&[33], 22)?;
    assert_ne!(digest(&delta, 8 * 4096)?, expected);
    assert!(digest(&delta, 7 * 4096).is_err());
    Ok(())
}
