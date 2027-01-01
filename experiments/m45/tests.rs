// Compile against the same dependencies as the Firecracker build.
use super::*;

#[test]
fn unsupported_ioctl_leaves_the_snapshot_alone() {
    use std::io::{Seek, Write};
    use std::os::fd::FromRawFd;

    // SAFETY: valid C string. Transfer the fresh descriptor once after checking it.
    let fd = unsafe { libc::memfd_create(c"m45-test".as_ptr(), libc::MFD_CLOEXEC) };
    assert!(fd >= 0);
    // SAFETY: this test owns the new memfd.
    let mut file = unsafe { File::from_raw_fd(fd) };
    file.set_len(RAM).unwrap();
    let other = File::open("/dev/null").unwrap();
    assert_eq!(try_prime(&file, &other), Err("empty"));
    file.write_all(&[1; 4096]).unwrap();
    assert_eq!(try_prime(&file, &other), Ok("ioctl"));
    assert_eq!(file.stream_position().unwrap(), 4096);
}

fn ranges(input: &[u64]) -> Option<Vec<(u64, u64)>> {
    let mut offsets = input.iter().copied();
    plan(|_, _| {
        offsets
            .next()
            .ok_or_else(|| std::io::Error::from_raw_os_error(libc::ENXIO))
    })
}

#[test]
fn handles_holes_and_boundaries() {
    assert_eq!(ranges(&[]), Some(vec![]));
    assert_eq!(
        ranges(&[0, 4096, 8192, 12288]),
        Some(vec![(0, 4096), (8192, 12288)])
    );
    assert_eq!(ranges(&[RAM - LIMIT, RAM]), Some(vec![(RAM - LIMIT, RAM)]));
}

#[test]
fn rejects_malformed_or_large_plans() {
    for bad in [
        &[1, 4096][..],
        &[0, 1],
        &[0, 0],
        &[0, 4096, 0, 4096],
        &[0, LIMIT + 4096],
        &[RAM, RAM + 4096],
        &[0],
    ] {
        assert!(ranges(bad).is_none());
    }
    assert!(plan(|_, _| Err(std::io::Error::from_raw_os_error(libc::EIO))).is_none());
    let offsets: Vec<_> = (0..514).map(|i| i * 4096).collect();
    assert!(ranges(&offsets[..512]).is_some());
    assert!(ranges(&offsets).is_none());
}
