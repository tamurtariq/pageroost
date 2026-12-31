//! Optional hints only. The parked VM holds offsets, never a mapping or
//! resident copy of the guest. No ordering or correctness depends on advice.
use super::RAM;
use std::{fs::File, ops::Range, os::fd::AsRawFd, path::Path};

const PAGE: usize = 4096;
const MAX_PAGES: usize = 4096;
const MAX_RANGES: usize = 256;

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

    pub(super) fn learn(path: &Path) -> Self {
        let Ok(f) = File::open(path) else {
            return Self::default();
        };
        let len = RAM as usize;
        let mut bits = vec![0u8; len / PAGE];
        // SAFETY: inspect page residency only, without faulting in guest
        // memory. The mapping never escapes and is not dereferenced. On
        // supported x86-64 KVM hosts the kernel base page size is 4096.
        let rc = unsafe {
            let p = libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_NONE,
                libc::MAP_PRIVATE,
                f.as_raw_fd(),
                0,
            );
            if p == libc::MAP_FAILED {
                return Self::default();
            }
            let rc = libc::mincore(p, len, bits.as_mut_ptr());
            libc::munmap(p, len);
            rc
        };
        if rc != 0 {
            return Self::default();
        }
        Self::from_residency(&bits)
    }

    pub(super) fn prefetch(&self, path: &Path) {
        if self.0.is_empty() {
            return;
        }
        let Ok(f) = File::open(path) else { return };
        for r in &self.0 {
            // SAFETY: the fd remains open and these are bounded ranges from
            // this session's last verified wake. Failure leaves lazy paging.
            unsafe {
                libc::posix_fadvise(
                    f.as_raw_fd(),
                    r.start as i64,
                    r.len() as i64,
                    libc::POSIX_FADV_WILLNEED,
                );
            }
        }
    }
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
