//! Optional PageRoost experiment for Linux x86-64, before starting vCPU threads.
use crate::vstate::memory::GuestRegionMmap;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use vm_memory::GuestMemoryRegion;

static ENABLED: AtomicBool = AtomicBool::new(false);
const RAM: u64 = 2 << 30;
const LIMIT: u64 = 96 << 20;

/// Enable only through an explicit VMM command line switch.
pub fn enable() {
    ENABLED.store(true, Ordering::Relaxed);
}

pub(crate) fn backing(regions: &[GuestRegionMmap]) -> Option<Arc<File>> {
    let [region] = regions else { return None };
    if !ENABLED.load(Ordering::Relaxed) || region.start_addr().0 != 0 || region.len() != RAM {
        return None;
    }
    let offset = region.file_offset()?;
    (offset.start() == 0).then(|| Arc::clone(offset.arc()))
}

fn plan(mut seek: impl FnMut(u64, i32) -> std::io::Result<u64>) -> Option<Vec<(u64, u64)>> {
    let mut cursor = 0;
    let mut remaining = LIMIT;
    let mut runs = Vec::new();
    while cursor < RAM {
        let start = match seek(cursor, libc::SEEK_DATA) {
            Ok(start) => start,
            Err(e) if e.raw_os_error() == Some(libc::ENXIO) => break,
            Err(_) => return None,
        };
        let end = seek(start, libc::SEEK_HOLE).ok()?;
        if start < cursor
            || end <= start
            || end > RAM
            || (start | end) & 4095 != 0
            || runs.len() == 256
        {
            return None;
        }
        remaining = remaining.checked_sub(end - start)?;
        runs.push((start, end));
        cursor = end;
    }
    Some(runs)
}

pub(crate) fn prime(file: &File, cpu: &impl AsRawFd) {
    if let Err(reason) = try_prime(file, cpu) {
        eprintln!("PageRoost prefault skipped={reason}");
    }
}

fn try_prime(file: &File, cpu: &impl AsRawFd) -> Result<&'static str, &'static str> {
    let started = Instant::now();
    let seek = |offset, whence| {
        // SAFETY: live snapshot fd, no pointers. Restore the shared offset after scanning.
        let result = unsafe { libc::lseek(file.as_raw_fd(), offset as i64, whence) };
        u64::try_from(result).map_err(|_| std::io::Error::last_os_error())
    };
    let Ok(saved) = seek(0, libc::SEEK_CUR) else {
        return Err("offset");
    };
    let runs = plan(seek);
    seek(saved, libc::SEEK_SET).map_err(|_| "reset_offset")?;
    let runs = runs.ok_or("extent_scan_or_budget")?;
    if runs.is_empty() {
        return Err("empty");
    }
    // Queue file reads before the synchronous KVM requests fault in the mapping.
    // Never advise across a hole, even on a large sparse memory file.
    for &(start, end) in &runs {
        if started.elapsed() >= Duration::from_millis(50) {
            break;
        }
        // SAFETY: live backing file and checked, positive, in-range lengths.
        unsafe {
            libc::posix_fadvise(
                file.as_raw_fd(),
                start as i64,
                (end - start) as i64,
                libc::POSIX_FADV_WILLNEED,
            );
        }
    }
    let mut bytes = 0;
    let mut calls = 0;
    let mut status = "complete";
    'outer: for (mut gpa, end) in runs {
        while gpa < end {
            if calls >= 512 || started.elapsed() >= Duration::from_millis(200) {
                status = "budget";
                break 'outer;
            }
            let size = (end - gpa).min(2 << 20);
            let mut request = kvm_bindings::kvm_pre_fault_memory {
                gpa,
                size,
                ..Default::default()
            };
            calls += 1;
            // SAFETY: Linux x86-64 _IOWR(KVMIO, 0xd5, struct kvm_pre_fault_memory).
            // The restored vCPU is stopped. The ioctl only borrows the live request.
            const _: () = assert!(size_of::<kvm_bindings::kvm_pre_fault_memory>() == 64);
            let result = unsafe { libc::ioctl(cpu.as_raw_fd(), 0xc040_aed5u32 as _, &mut request) };
            if result != 0 {
                status = "ioctl";
                break 'outer;
            }
            if request.size >= size || request.gpa != gpa + (size - request.size) {
                status = "progress";
                break 'outer;
            }
            bytes += request.gpa - gpa;
            gpa = request.gpa;
        }
    }
    eprintln!(
        "PageRoost prefault bytes={bytes} calls={calls} elapsed_us={} status={status}",
        started.elapsed().as_micros()
    );
    Ok(status)
}
