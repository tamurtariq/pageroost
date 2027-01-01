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

pub(super) const NARROW_PYTHON: bool = cfg!(feature = "narrow-python-wake");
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
    python && learned.is_some_and(|h| !h.spans.is_empty())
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
            "Wake advised_bytes={bytes} submit_us={} radius_pages={}",
            start.elapsed().as_micros(),
            hints.radius_pages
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
pub(super) struct Hints {
    spans: Vec<Range<usize>>,
    radius_pages: usize,
}

// One VMM process per restore. Field 12 excludes faults in its children.
fn major_faults(stat: &str) -> Option<u64> {
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(9)?
        .parse()
        .ok()
}

fn next_radius(pages: usize, faults: Option<u64>) -> usize {
    match faults {
        Some(4..) => (pages + 8).min(16),
        Some(0..=1) => pages.saturating_sub(4),
        _ => pages,
    }
}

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
        Self {
            spans: out,
            radius_pages: 0,
        }
    }

    pub(super) fn learn(path: &Path, pid: u32, sparse: bool) -> Self {
        mapped_pages(path, pid, sparse)
            .map(|bits| Self::from_residency(&bits))
            .unwrap_or_default()
    }

    pub(super) fn refresh(&mut self, path: &Path, pid: u32) {
        // The first wake used broad startup advice, so its fault count
        // cannot predict misses with the narrower repeat-wake map.
        if self.spans.is_empty() {
            *self = Self::learn(path, pid, NARROW_PYTHON);
            self.radius_pages = 8;
            return;
        }
        let faults = std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .as_deref()
            .and_then(major_faults);
        self.radius_pages = next_radius(self.radius_pages, faults);
        if matches!(faults, Some(4..)) {
            let sample = Self::learn(path, pid, NARROW_PYTHON);
            if !sample.spans.is_empty() {
                self.spans = sample.spans;
            }
        }
    }

    // Keep every sampled page. Expand into adjacent gaps only while there
    // is spare budget. Never bridge a hole by more than the chosen radius
    // per side, and merge touching requests.
    fn ranges(&self, headroom: Option<u64>) -> Vec<Range<usize>> {
        if self.radius_pages == 0 || headroom.unwrap_or(0) < 1024 * MIB {
            return self.spans.clone();
        }
        let mut extra = 4 * MIB as usize;
        let mut out: Vec<Range<usize>> = Vec::with_capacity(self.spans.len());
        for (i, r) in self.spans.iter().enumerate() {
            let prev = out.last().map_or(0, |p| p.end);
            let next = self.spans.get(i + 1).map_or(RAM as usize, |p| p.start);
            let left = (r.start - prev).min(self.radius_pages * PAGE).min(extra);
            extra -= left;
            let right = (next - r.end).min(self.radius_pages * PAGE).min(extra);
            extra -= right;
            let span = r.start - left..r.end + right;
            if let Some(last) = out.last_mut()
                && last.end == span.start
            {
                last.end = span.end;
            } else {
                out.push(span);
            }
        }
        out
    }

    fn prefetch(&self, path: &Path) -> usize {
        if self.spans.is_empty() {
            return 0;
        }
        let Ok(f) = File::open(path) else { return 0 };
        let mut advised = 0;
        let headroom = if self.radius_pages > 0 {
            super::super::writers::available()
        } else {
            None
        };
        for r in self.ranges(headroom) {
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

// A private write into a snapshot hole can set the pagemap present bit,
// but there are no backing bytes to prefetch there. For sparse checkpoints
// read only entries covering data. Fall back to the original scan if the
// filesystem cannot provide a small, aligned extent list.
fn data_pages(file: &File) -> Vec<Range<usize>> {
    match super::sparse::bounded_extents(file, RAM, MAX_RANGES) {
        Ok(extents) => extents
            .into_iter()
            .map(|r| r.start as usize / PAGE..r.end as usize / PAGE)
            .collect(),
        Err(_) => std::iter::once(0..RAM as usize / PAGE).collect(),
    }
}

fn overlap(mapping: Range<usize>, extent: &Range<usize>) -> Option<Range<usize>> {
    let start = mapping.start.max(extent.start);
    let end = mapping.end.min(extent.end);
    (start < end).then_some(start..end)
}

// mincore also sees speculative filesystem read-ahead. Only use the present
// bit for pages mapped in the supervised child's private RAM file. Match by
// device and inode because the jailer changes the path. Nothing here is
// required for restore, including access to the child's procfs entries.
fn mapped_pages(path: &Path, pid: u32, sparse: bool) -> Option<Vec<u8>> {
    let (memory, pages) = if sparse {
        let file = File::open(path).ok()?;
        (file.metadata().ok()?, data_pages(&file))
    } else {
        let all = std::iter::once(0..RAM as usize / PAGE).collect();
        (path.metadata().ok()?, all)
    };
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
        let end = first.checked_add(count)?;
        if end > bits.len() {
            return None;
        }
        for span in pages.iter().filter_map(|r| overlap(first..end, r)) {
            let mut at = ((start / PAGE + (span.start - first)) * 8) as u64;
            for chunk in bits[span].chunks_mut(buf.len() / 8) {
                let data = &mut buf[..chunk.len() * 8];
                pagemap.read_exact_at(data, at).ok()?;
                for (bit, entry) in chunk.iter_mut().zip(data.chunks_exact(8)) {
                    // Linux x86-64 pagemap bit 63 is present.
                    *bit |= entry[7] >> 7;
                }
                at += data.len() as u64;
            }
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
    let last = RAM as usize / PAGE - 1;
    assert_eq!(data_pages(&f), vec![0..1, last..last + 1]);
    assert_eq!(ranges[0].start, 0);
    assert_eq!(ranges[1].end, RAM);
    assert!(super::sparse::bounded_extents(&f, RAM, 1).is_err());
    f.set_len(PAGE as u64).unwrap();
    let fallback = data_pages(&f);
    assert_eq!(fallback.len(), 1);
    assert_eq!(fallback[0], 0..RAM as usize / PAGE);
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
    file.write_all_at(&[1; PAGE], offset as u64).unwrap();
    let second = offset + 4 * PAGE;
    file.write_all_at(&[2; PAGE], second as u64).unwrap();
    file.sync_all().unwrap();
    // Map two sparse extents with a gap before the first data page. The pagemap read must
    // use the virtual address of the intersection, not the mapping base.
    let gap = 4 * PAGE;
    let len = gap + second - offset + PAGE;
    // SAFETY: use a mapping in this test's private file. Only touch
    // the mapping after checking mmap succeeded and before unmapping.
    unsafe {
        let ptr = libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE,
            file.as_raw_fd(),
            (offset - gap) as libc::off_t,
        );
        assert_ne!(ptr, libc::MAP_FAILED);
        std::ptr::write_volatile(ptr.cast::<u8>().add(gap), 1);
        std::ptr::write_volatile(ptr.cast::<u8>().add(len - PAGE), 2);
        // Private COW pages in holes are present but have no backing bytes.
        std::ptr::write_volatile(ptr.cast::<u8>().add(gap + PAGE), 3);
        // tmpfs may materialize the hole on the private fault. Only
        // extents still reported as holes should be excluded.
        let page = offset / PAGE + 1;
        let backed = data_pages(&file).iter().any(|span| span.contains(&page));
        let sparse = Hints::learn(&path, std::process::id(), true);
        let full = Hints::learn(&path, std::process::id(), false);
        assert_eq!(libc::munmap(ptr, len), 0);
        std::fs::remove_file(&path).unwrap();
        let first_end = offset + if backed { 2 * PAGE } else { PAGE };
        assert_eq!(sparse.spans, vec![offset..first_end, second..second + PAGE]);
        assert_eq!(
            full.spans,
            vec![offset..offset + 2 * PAGE, second..second + PAGE]
        );
    }
    assert!(
        Hints::learn(&path, std::process::id(), true)
            .spans
            .is_empty()
    );
}

#[test]
fn adapts_to_major_faults_only_with_headroom() {
    assert_eq!(
        major_faults("123 (a ) vm) S 1 2 3 4 5 6 7 8 12 44"),
        Some(12)
    );
    assert_eq!(major_faults("missing"), None);
    assert_eq!(next_radius(0, Some(4)), 8);
    assert_eq!(next_radius(16, Some(20)), 16);
    assert_eq!(next_radius(8, Some(1)), 4);
    assert_eq!(next_radius(0, Some(0)), 0);
    assert_eq!(next_radius(8, None), 8);
    assert_eq!(next_radius(8, Some(3)), 8);
    let end = RAM as usize;
    let hints = Hints {
        spans: vec![0..PAGE, 3 * PAGE..4 * PAGE, end - PAGE..end],
        radius_pages: 8,
    };
    assert_eq!(hints.ranges(None), hints.spans);
    assert_eq!(hints.ranges(Some(1024 * MIB - 1)), hints.spans);
    assert_eq!(
        hints.ranges(Some(1024 * MIB)),
        [0..12 * PAGE, end - 9 * PAGE..end]
    );
    let scattered = Hints {
        spans: (0..MAX_RANGES)
            .map(|i| i * 128 * PAGE..(i * 128 + 16) * PAGE)
            .collect(),
        radius_pages: 16,
    };
    let ranges = scattered.ranges(Some(1024 * MIB));
    assert_eq!(
        ranges.iter().map(|r| r.len()).sum::<usize>(),
        20 * MIB as usize
    );
    assert!(
        scattered
            .spans
            .iter()
            .all(|r| ranges.iter().any(|s| s.start <= r.start && r.end <= s.end))
    );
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
        Hints::from_residency(&[0, 1, 3, 0, 2, 1]).spans,
        [PAGE..3 * PAGE, 5 * PAGE..6 * PAGE]
    );
    assert_eq!(
        Hints::from_residency(&[1; MAX_PAGES * 2]).spans[0].len(),
        MAX_PAGES * PAGE
    );
    assert_eq!(
        Hints::from_residency(&[1, 0].repeat(500)).spans.len(),
        MAX_RANGES
    );
}

#[test]
fn sparse_scan_clips_each_extent_to_the_mapping() {
    assert_eq!(overlap(12..20, &(4..12)), None);
    assert_eq!(overlap(12..20, &(20..21)), None);
    assert_eq!(overlap(12..20, &(8..14)), Some(12..14));
    assert_eq!(overlap(12..20, &(16..22)), Some(16..20));
    assert_eq!(overlap(12..20, &(14..16)), Some(14..16));
}
