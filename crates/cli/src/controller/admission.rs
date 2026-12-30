//! Admission across independent root-owned supervisors. Locks are scoped to
//! open file descriptions and released by Linux on exit, even on a crash.
use super::ns;
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    fs::{File, TryLockError},
    os::unix::fs::{FileExt, OpenOptionsExt},
    path::Path,
    thread,
    time::Duration,
};

const LANES: usize = 3;
const GAP: u64 = 16_000_000;
const STAGGER: u64 = 8_000_000;
// Leave room for a 10 s guest execution inside the 15 s control RPC.
const QUEUE: u64 = 4_000_000_000;
const POLL: u64 = 500_000;

pub fn settings() -> Value {
    json!({"lanes":LANES,"gap_ns":GAP,"stagger_ns":STAGGER,"queue_ns":QUEUE})
}

// The clock lock only serializes the decision, never a sleep or tool run.
fn lock(path: &Path) -> Result<Option<File>> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    ensure!(file.metadata()?.is_file(), "invalid admission file");
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

fn delay(prior: u64, now: u64, start: u64) -> u64 {
    prior
        .saturating_add(GAP)
        .min(start + STAGGER)
        .saturating_sub(now)
}

pub struct Permit {
    lane: File,
    event: Value,
}

impl Permit {
    pub fn finish(mut self) -> Value {
        self.event["finished_ns"] = ns().into();
        drop(self.lane);
        self.event
    }
}

pub fn acquire(dir: &Path, timeout_ms: u32) -> Result<Option<Permit>> {
    let start = ns();
    let deadline = start + QUEUE.min(u64::from(timeout_ms) * 1_000_000);
    let mut stagger = 0;
    let mut full = false;
    let mut retries = 0;
    let clock = dir.join("pageroost-build.clock");
    while ns() < deadline {
        let mut sleep = POLL;
        if let Some(gate) = lock(&clock)? {
            let mut lane = None;
            for index in 0..LANES {
                if let Some(file) = lock(&dir.join(format!("pageroost-build.{index}")))? {
                    lane = Some((index, file));
                    break;
                }
            }
            if let Some((index, file)) = lane {
                let mut bytes = [0u8; 8];
                if gate.metadata()?.len() != 0 {
                    gate.read_exact_at(&mut bytes, 0)?;
                }
                let prior = u64::from_le_bytes(bytes);
                let now = ns();
                ensure!(prior <= now, "invalid admission clock");
                if now >= deadline {
                    return Ok(None);
                }
                let wait = delay(prior, now, start);
                if wait == 0 {
                    gate.write_all_at(&now.to_le_bytes(), 0)?;
                    return Ok(Some(Permit {
                        lane: file,
                        event: json!({
                            "lane":index,"queued_ns":start,"prior_ns":prior,"admitted_ns":now,
                            "stagger_ns":stagger,"capacity_wait":full,"retries":retries
                        }),
                    }));
                }
                sleep = wait.min(deadline - now);
                stagger += sleep;
            } else {
                full = true;
            }
        }
        retries += 1;
        thread::sleep(Duration::from_nanos(
            sleep.min(deadline.saturating_sub(ns())),
        ));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spacing_uses_only_the_remaining_stagger_budget() {
        let start = GAP * 4;
        assert_eq!(delay(0, start, start), 0);
        assert_eq!(delay(start - 10_000_000, start, start), 6_000_000);
        assert_eq!(delay(start, start + 1, start), STAGGER - 1);
        assert_eq!(delay(start + STAGGER, start + STAGGER, start), 0);
    }

    #[test]
    fn independent_descriptors_enforce_capacity_and_release() {
        let dir = std::env::temp_dir().join(format!("pr-gate-{}-{}", std::process::id(), ns()));
        std::fs::create_dir(&dir).unwrap();
        let mut held: Vec<_> = (0..LANES)
            .map(|i| {
                let p = acquire(&dir, 500).unwrap().unwrap();
                assert_eq!(p.event["lane"], i);
                assert!(p.event["stagger_ns"].as_u64().unwrap() <= STAGGER);
                p
            })
            .collect();
        assert!(acquire(&dir, 4).unwrap().is_none());
        drop(held.remove(1));
        let next = acquire(&dir, 500).unwrap().unwrap().finish();
        assert_eq!(next["lane"], 1);
        assert!(next["finished_ns"].as_u64() >= next["admitted_ns"].as_u64());
        drop(held);
        assert!(acquire(&dir, 0).unwrap().is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
