//! Optional hints only. The parked VM holds offsets, never a mapping or
//! resident copy of the guest. No ordering or correctness depends on advice.
use super::RAM;
use std::{
    fs::File,
    ops::Range,
    os::{
        fd::AsRawFd,
        unix::fs::{FileExt, MetadataExt},
    },
    path::Path,
};

const PAGE: usize = 4096;
const MAX_PAGES: usize = 4096;
const MAX_RANGES: usize = 256;

// The first Python process needs guest page-cache and interpreter pages
// beyond the vsock working set learned at the first verified wake.
const MIB: u64 = 1024 * 1024;
const PYTHON_LIMIT: u64 = 96 * MIB;

fn startup_ranges(file: &File, headroom: Option<u64>) -> Option<Vec<Range<u64>>> {
    if headroom? < 1024 * MIB || file.metadata().ok()?.blocks() > PYTHON_LIMIT / 512 {
        return None;
    }
    let ranges = super::sparse::bounded_extents(file, RAM, MAX_RANGES).ok()?;
    let bytes = ranges.iter().map(|r| r.end - r.start).sum::<u64>();
    (bytes > 0 && bytes <= PYTHON_LIMIT).then_some(ranges)
}

// Keep the broad Python read off the wake path once we know which pages
// were present at the first verified status reply. Empty hints can also
// mean pagemap is unavailable, so retain the original startup path then.
pub(super) fn defer_python(python: bool, learned: Option<&Hints>) -> bool {
    python && learned.is_some_and(|h| !h.0.is_empty())
}

pub(super) fn prefetch(path: &Path, python: bool, learned: Option<&Hints>) {
    if python {
        let start = std::time::Instant::now();
        let bytes = python_startup(path).unwrap_or_default();
        eprintln!(
            "Python startup advised_bytes={bytes} submit_us={}",
            start.elapsed().as_micros()
        );
        if bytes > 0 {
            return;
        }
    }
    if let Some(hints) = learned {
        let start = std::time::Instant::now();
        let bytes = hints.prefetch(path);
        eprintln!(
            "Wake advised_bytes={bytes} submit_us={}",
            start.elapsed().as_micros()
        );
    }
}

fn python_startup(path: &Path) -> Option<u64> {
    let f = File::open(path).ok()?;
    let ranges = startup_ranges(&f, super::super::writers::available())?;
    let mut advised = 0;
    for r in ranges {
        let mut offset = r.start;
        while offset < r.end {
            let bytes = (r.end - offset).min(2 * MIB);
            // SAFETY: this live descriptor refers to the verified private
            // RAM file. Advice never modifies data or determines correctness.
            let rc = unsafe {
                libc::posix_fadvise(
                    f.as_raw_fd(),
                    offset as i64,
                    bytes as i64,
                    libc::POSIX_FADV_WILLNEED,
                )
            };
            if rc != 0 {
                return Some(advised);
            }
            advised += bytes;
            offset += bytes;
        }
    }
    Some(advised)
}

#[derive(Default)]
pub(super) struct Hints(Vec<Range<usize>>);

impl Hints {
    fn from_residency(bits: &[u8]) -> Self {
        let mut out = Vec::new();
        let mut budget = MAX_PAGES;
        let mut start = 0;
        while start < bits.len() && budget > 0 && out.len() < MAX_RANGES {
            if bits[start] & 1 == 0 {
                start += 1;
                continue;
            }
            let mut end = start;
            while end < bits.len() && bits[end] & 1 != 0 && end - start < budget {
                end += 1;
            }
            out.push(start * PAGE..end * PAGE);
            budget -= end - start;
            start = end;
        }
        Self(out)
    }

    pub(super) fn learn(path: &Path, pid: u32) -> Self {
        mapped_pages(path, pid)
            .map(|bits| Self::from_residency(&bits))
            .unwrap_or_default()
    }

    fn prefetch(&self, path: &Path) -> usize {
        if self.0.is_empty() {
            return 0;
        }
        let Ok(f) = File::open(path) else { return 0 };
        let mut advised = 0;
        for r in &self.0 {
            // SAFETY: the fd remains open and these are bounded ranges from
            // this session's last verified wake. Failure leaves lazy paging.
            let rc = unsafe {
                libc::posix_fadvise(
                    f.as_raw_fd(),
                    r.start as i64,
                    r.len() as i64,
                    libc::POSIX_FADV_WILLNEED,
                )
            };
            if rc == 0 {
                advised += r.len();
            }
        }
        advised
    }
}

// mincore also sees speculative filesystem read-ahead. Only use the present
// bit for pages mapped in the supervised child's private RAM file. Match by
// device and inode because the jailer changes the path. Nothing here is
// required for restore, including access to the child's procfs entries.
fn mapped_pages(path: &Path, pid: u32) -> Option<Vec<u8>> {
    let memory = path.metadata().ok()?;
    if memory.len() != RAM {
        return None;
    }
    let maps = std::fs::read_to_string(format!("/proc/{pid}/maps")).ok()?;
    let pagemap = File::open(format!("/proc/{pid}/pagemap")).ok()?;
    let mut bits = vec![0; RAM as usize / PAGE];
    let mut remaining = bits.len();
    let mut buf = [0u8; 16384];
    for line in maps.lines() {
        let mut fields = line.split_whitespace();
        let range = fields.next()?;
        let _perms = fields.next()?;
        let offset = fields.next()?;
        let (major, minor) = fields.next()?.split_once(':')?;
        if fields.next()?.parse::<u64>().ok()? != memory.ino()
            || u32::from_str_radix(major, 16).ok()? != libc::major(memory.dev())
            || u32::from_str_radix(minor, 16).ok()? != libc::minor(memory.dev())
        {
            continue;
        }
        let (start, end) = range.split_once('-')?;
        let hex = |s| usize::from_str_radix(s, 16).ok();
        let start = hex(start)?;
        let count = hex(end)?.checked_sub(start)? / PAGE;
        remaining = remaining.checked_sub(count)?;
        let first = hex(offset)? / PAGE;
        let out = bits.get_mut(first..first.checked_add(count)?)?;
        let mut at = (start / PAGE * 8) as u64;
        for chunk in out.chunks_mut(buf.len() / 8) {
            let data = &mut buf[..chunk.len() * 8];
            pagemap.read_exact_at(data, at).ok()?;
            for (bit, entry) in chunk.iter_mut().zip(data.chunks_exact(8)) {
                // Linux x86-64 pagemap bit 63 is present.
                *bit |= entry[7] >> 7;
            }
            at += data.len() as u64;
        }
    }
    Some(bits)
}

#[test]
fn python_advice_respects_memory_and_sparse_file_limits() {
    let path = std::env::temp_dir().join(format!("pr-python-{}", std::process::id()));
    let f = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    std::fs::remove_file(path).unwrap();
    let enough = Some(1024 * MIB);
    f.set_len(RAM).unwrap();
    assert!(startup_ranges(&f, enough).is_none());
    f.write_all_at(&[1; PAGE], 0).unwrap();
    f.write_all_at(&[2; PAGE], RAM - PAGE as u64).unwrap();
    f.sync_all().unwrap();
    assert!(startup_ranges(&f, None).is_none());
    assert!(startup_ranges(&f, Some(1024 * MIB - 1)).is_none());
    let ranges = startup_ranges(&f, enough).unwrap();
    assert_eq!(ranges.len(), 2);
    assert_eq!(ranges[0].start, 0);
    assert_eq!(ranges[1].end, RAM);
    assert!(super::sparse::bounded_extents(&f, RAM, 1).is_err());
    f.set_len(PAGE as u64).unwrap();
    assert!(startup_ranges(&f, enough).is_none());
}

#[test]
fn learns_only_present_pages_at_the_correct_file_offset() {
    use std::os::unix::fs::OpenOptionsExt;
    let path = std::env::temp_dir().join(format!("pr-hints-{}", std::process::id()));
    let file = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.set_len(RAM).unwrap();
    let offset = 12 * PAGE;
    // SAFETY: use a single page in this test's private file. Only touch
    // the mapping after checking mmap succeeded and before unmapping.
    unsafe {
        let ptr = libc::mmap(
            std::ptr::null_mut(),
            PAGE,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE,
            file.as_raw_fd(),
            offset as libc::off_t,
        );
        assert_ne!(ptr, libc::MAP_FAILED);
        std::ptr::write_volatile(ptr.cast::<u8>(), 1);
        let hints = Hints::learn(&path, std::process::id());
        assert_eq!(libc::munmap(ptr, PAGE), 0);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(hints.0.len(), 1);
        assert_eq!(hints.0[0], offset..offset + PAGE);
    }
    assert!(Hints::learn(&path, std::process::id()).0.is_empty());
}

#[test]
fn defer_only_after_learning_a_python_wake() {
    let empty = Hints::default();
    let learned = Hints::from_residency(&[0, 1, 1, 0]);
    assert!(!defer_python(true, None));
    assert!(!defer_python(true, Some(&empty)));
    assert!(!defer_python(false, Some(&learned)));
    assert!(defer_python(true, Some(&learned)));
    assert_eq!(learned.prefetch(Path::new("")), 0);
}

#[test]
fn hints_are_bounded_and_skip_cold_holes() {
    assert_eq!(
        Hints::from_residency(&[0, 1, 3, 0, 2, 1]).0,
        [PAGE..3 * PAGE, 5 * PAGE..6 * PAGE]
    );
    assert_eq!(
        Hints::from_residency(&[1; MAX_PAGES * 2]).0[0].len(),
        MAX_PAGES * PAGE
    );
    assert_eq!(
        Hints::from_residency(&[1, 0].repeat(500)).0.len(),
        MAX_RANGES
    );
}
