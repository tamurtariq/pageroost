//! Admission across independent root-owned supervisors. Locks are scoped to
//! open file descriptions and released by Linux on exit, even on a crash.
use super::{Outcome, ns};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::collections::VecDeque;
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

const MAX_LANES: usize = 8;
const FLOOR: u64 = 4_000_000;
const CEILING: u64 = 40_000_000;
const HISTORY: usize = 8;

pub fn settings(adaptive: bool) -> Value {
    let mut settings = json!({"lanes":LANES,"gap_ns":GAP,"stagger_ns":STAGGER,"queue_ns":QUEUE});
    if adaptive {
        settings["elastic"] =
            json!({"max_lanes":MAX_LANES,"floor_ns":FLOOR,"ceiling_ns":CEILING,"history":HISTORY});
    }
    settings
}

/// One model per boot. Only successful, distinct, incremental builds train it.
/// Guest elapsed time excludes admission delay, so queues cannot feed back
/// into their own threshold. Excess time is a proxy, not a causal measurement.
pub struct Feedback {
    last: u64,
    recent: VecDeque<u64>,
    cost: u64,
}

impl Default for Feedback {
    fn default() -> Self {
        Self {
            last: 0,
            recent: VecDeque::with_capacity(HISTORY),
            cost: FLOOR,
        }
    }
}

impl Feedback {
    fn observe(&mut self, result: &Outcome, peers: usize) {
        if result.state != "exited" || result.exit != Some(0) || result.id <= self.last {
            return;
        }
        let cold = self.last == 0;
        self.last = result.id;
        if cold {
            return;
        }
        let elapsed = result.elapsed_us.saturating_mul(1000);
        if self.recent.len() == HISTORY {
            self.recent.pop_front();
        }
        self.recent.push_back(elapsed);
        let baseline = *self.recent.iter().min().unwrap();
        let excess = if peers > 0 { elapsed - baseline } else { 0 };
        self.cost = ((3 * self.cost + excess.min(CEILING)) / 4).clamp(FLOOR, CEILING);
    }

    fn limit(&self, age: u64) -> usize {
        LANES + (age / self.cost).min((MAX_LANES - LANES) as u64) as usize
    }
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
    peers: usize,
    event: Value,
}

impl Permit {
    pub fn finish(mut self, feedback: Option<&mut Feedback>, result: &Outcome) -> Value {
        self.event["finished_ns"] = ns().into();
        drop(self.lane);
        if let Some(model) = feedback {
            model.observe(result, self.peers);
            self.event["next_cost_ns"] = model.cost.into();
        }
        self.event
    }
}

pub fn acquire(dir: &Path, timeout_ms: u32, feedback: Option<&Feedback>) -> Result<Option<Permit>> {
    let start = ns();
    let deadline = start + QUEUE.min(u64::from(timeout_ms) * 1_000_000);
    let mut stagger = 0;
    let mut full_since = None;
    let count = if feedback.is_some() { MAX_LANES } else { LANES };
    let mut retries = 0;
    let clock = dir.join("pageroost-build.clock");
    while ns() < deadline {
        let mut sleep = POLL;
        if let Some(gate) = lock(&clock)? {
            let mut lane = None;
            // No other grant can occur during this scan. Releases can
            // only reduce concurrency. Count all occupied lanes, including
            // higher ones that may outlive a lower-numbered permit.
            let mut peers = 0;
            let scan = ns();
            for index in 0..count {
                if let Some(file) = lock(&dir.join(format!("pageroost-build.{index}")))? {
                    if lane.is_none() {
                        lane = Some((index, file));
                    }
                    if feedback.is_none() {
                        break;
                    }
                } else {
                    peers += 1;
                }
            }
            let checked = ns();
            let age = full_since.map_or(0, |first| checked - first);
            let limit = feedback.map_or(LANES, |model| model.limit(age));
            if let Some((index, file)) = lane
                && peers < limit
            {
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
                    let mut event = json!({
                        "lane":index,"queued_ns":start,"prior_ns":prior,"admitted_ns":now,
                        "stagger_ns":stagger,"capacity_wait":full_since.is_some(),"retries":retries
                    });
                    if let Some(model) = feedback {
                        event["elastic"] = json!({"peers":peers,"limit":limit,"cost_ns":model.cost,
                            "full_since_ns":full_since,"checked_ns":checked,"scan_ns":scan});
                    }
                    return Ok(Some(Permit {
                        lane: file,
                        peers,
                        event,
                    }));
                }
                sleep = wait.min(deadline - now);
                stagger += sleep;
            } else {
                full_since.get_or_insert(checked);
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
    fn only_new_successful_warm_builds_train_the_cost() {
        let mut model = Feedback::default();
        let mut reply = Outcome {
            id: 1,
            state: "exited".into(),
            exit: Some(0),
            elapsed_us: 800_000,
            ..Default::default()
        };
        model.observe(&reply, 3);
        assert!(model.recent.is_empty());
        reply.id = 2;
        reply.elapsed_us = 100_000;
        model.observe(&reply, 0);
        reply.elapsed_us = 200_000;
        model.observe(&reply, 3);
        reply.id = 3;
        reply.exit = Some(1);
        model.observe(&reply, 3);
        assert_eq!(model.recent.len(), 1);
        reply.id = 4;
        reply.exit = Some(0);
        model.observe(&reply, 3);
        assert_eq!(model.cost, 13_000_000);
        assert_eq!(model.limit(12_999_999), LANES);
        assert_eq!(model.limit(13_000_000), LANES + 1);
        assert_eq!(model.limit(u64::MAX), MAX_LANES);
        for id in 5..=14 {
            reply.id = id;
            model.observe(&reply, 0);
        }
        assert_eq!(model.cost, FLOOR);
        assert_eq!(model.recent.len(), HISTORY);
        assert_eq!(model.recent.front(), Some(&200_000_000));
    }

    #[test]
    fn extra_permits_require_waiting_even_when_low_lanes_free_up() {
        let dir = std::env::temp_dir().join(format!("pr-elastic-{}-{}", std::process::id(), ns()));
        std::fs::create_dir(&dir).unwrap();
        let model = Feedback::default();
        let mut held = Vec::new();
        for i in 0..MAX_LANES {
            let p = acquire(&dir, 500, Some(&model)).unwrap().unwrap();
            assert_eq!(p.peers, i);
            assert_eq!(p.event["capacity_wait"], i >= LANES);
            assert!(p.event["elastic"]["limit"].as_u64().unwrap() > i as u64);
            held.push(p);
        }
        assert!(acquire(&dir, 5, Some(&model)).unwrap().is_none());
        drop(held.remove(0));
        let p = acquire(&dir, 500, Some(&model)).unwrap().unwrap();
        assert_eq!(p.event["lane"], 0);
        let e = &p.event["elastic"];
        assert!(
            e["checked_ns"].as_u64().unwrap() - e["full_since_ns"].as_u64().unwrap() >= 5 * FLOOR
        );
        drop(p);
        drop(held);
        let p = acquire(&dir, 500, Some(&model)).unwrap().unwrap();
        assert_eq!(p.event["elastic"]["limit"], LANES);
        drop(p);
        std::fs::remove_dir_all(dir).unwrap();
    }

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
                let p = acquire(&dir, 500, None).unwrap().unwrap();
                assert_eq!(p.event["lane"], i);
                assert!(p.event["stagger_ns"].as_u64().unwrap() <= STAGGER);
                p
            })
            .collect();
        assert!(acquire(&dir, 4, None).unwrap().is_none());
        drop(held.remove(1));
        let next = acquire(&dir, 500, None)
            .unwrap()
            .unwrap()
            .finish(None, &Outcome::default());
        assert_eq!(next["lane"], 1);
        assert!(next["finished_ns"].as_u64() >= next["admitted_ns"].as_u64());
        drop(held);
        assert!(acquire(&dir, 0, None).unwrap().is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
