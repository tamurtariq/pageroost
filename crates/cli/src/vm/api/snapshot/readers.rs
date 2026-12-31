//! Pace the read-intensive part of a fleet wake. These are soft permits:
//! a contended or unavailable lock must not strand a committed checkpoint.
use super::super::writers;
use std::{
    fs::File,
    path::Path,
    thread,
    time::{Duration, Instant},
};

const READERS: usize = 4;
const WINDOW: Duration = Duration::from_millis(32);

fn acquire_in(dir: &Path, window: Duration) -> Option<File> {
    let start = Instant::now();
    loop {
        for i in 0..READERS {
            let path = dir.join(format!("pageroost-restore-{i}.lock"));
            if let Some(permit) = writers::lock(&path).ok()? {
                return Some(permit);
            }
        }
        let remaining = window.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return None;
        }
        thread::sleep(remaining.min(Duration::from_millis(2)));
    }
}

pub(super) fn acquire() -> Option<File> {
    acquire_in(Path::new("/run"), WINDOW)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saturation_falls_back_and_dropped_permits_are_reusable() {
        let dir = std::env::temp_dir().join(format!("pr-readers-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let held: Vec<_> = (0..READERS)
            .map(|_| acquire_in(&dir, Duration::ZERO).unwrap())
            .collect();
        assert!(acquire_in(&dir, Duration::from_millis(1)).is_none());
        drop(held);
        assert!(acquire_in(&dir, Duration::ZERO).is_some());
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(acquire_in(&dir, WINDOW).is_none());
    }
}
