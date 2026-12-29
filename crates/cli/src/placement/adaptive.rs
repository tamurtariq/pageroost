//! Only a completed build can change the next job's placement.
use super::{Placement, allowed, bind};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{fs::File, os::unix::fs::FileExt};

#[derive(Default)]
struct Feedback {
    last_build: u64,
    cold_pending: bool,
    wide: bool,
    streak: u8,
}

impl Feedback {
    fn completed(&mut self, id: u64, elapsed_us: u64, wait_ns: u64) -> &'static str {
        // A replay returns its cached cold duration even after later jobs.
        if id <= self.last_build {
            return "replay";
        }
        self.last_build = id;
        self.update(elapsed_us, wait_ns)
    }

    fn update(&mut self, elapsed_us: u64, wait_ns: u64) -> &'static str {
        if std::mem::take(&mut self.cold_pending) {
            return "cold_start";
        }
        if self.wide {
            if elapsed_us <= 48_000 && wait_ns <= 500_000 {
                self.streak += 1;
                if self.streak == 3 {
                    self.wide = false;
                    self.streak = 0;
                    return "recovered";
                }
            } else {
                self.streak = 0;
            }
        } else {
            let severe = wait_ns >= 4_000_000 || elapsed_us >= 70_000;
            if wait_ns >= 1_000_000 || elapsed_us >= 55_000 {
                self.streak += 1;
                if severe || self.streak == 2 {
                    self.wide = true;
                    self.streak = 0;
                    return if severe { "acute" } else { "sustained" };
                }
            } else {
                self.streak = 0;
            }
        }
        "hold"
    }
}

pub struct Adaptive {
    placement: Placement,
    task: File,
    policy: Feedback,
}

impl Adaptive {
    pub fn new(pid: u32, placement: &Placement, isolate_cold_start: bool) -> Result<Self> {
        let home = placement.siblings.as_ref().context("missing core mask")?;
        ensure!(
            home.len() < placement.allowed.len(),
            "adaptive placement needs multiple cores"
        );
        // Keep the original task's procfs descriptor. Do not follow a recycled
        // TID to a different process if the Firecracker worker exits.
        let task = File::open(format!("/proc/{pid}/task/{}/schedstat", placement.tid))?;
        let cpu = Self {
            placement: placement.clone(),
            task,
            policy: Feedback {
                cold_pending: isolate_cold_start,
                ..Feedback::default()
            },
        };
        cpu.sample()?;
        Ok(cpu)
    }

    fn mask(&self) -> &[usize] {
        if self.policy.wide {
            &self.placement.allowed
        } else {
            self.placement
                .siblings
                .as_deref()
                .expect("validated home mask")
        }
    }

    pub fn sample(&self) -> Result<(u64, u64)> {
        let mut buf = [0; 128];
        let n = self.task.read_at(&mut buf, 0)?;
        let mut tokens = std::str::from_utf8(&buf[..n])?.split_whitespace();
        let run = tokens.next().context("missing vCPU runtime")?.parse()?;
        let wait = tokens.next().context("missing vCPU wait")?.parse()?;
        ensure!(
            allowed(self.placement.tid)? == self.mask(),
            "external vCPU affinity change"
        );
        Ok((run, wait))
    }

    pub fn observe(&mut self, before: (u64, u64), id: u64, elapsed_us: u64) -> Result<Value> {
        let (runtime, wait) = self.sample()?;
        let runtime = runtime
            .checked_sub(before.0)
            .context("vCPU runtime regressed")?;
        let wait = wait.checked_sub(before.1).context("vCPU wait regressed")?;
        let was_wide = self.policy.wide;
        let reason = self.policy.completed(id, elapsed_us, wait);
        if was_wide != self.policy.wide {
            bind(self.placement.tid, self.mask())?;
        }
        Ok(
            json!({"runtime_ns":runtime, "wait_ns":wait, "elapsed_us":elapsed_us,
                  "was_wide":was_wide, "wide":self.policy.wide, "reason":reason}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolated_cold_build_cannot_prime_pressure() {
        let mut f = Feedback {
            cold_pending: true,
            ..Default::default()
        };
        assert_eq!(f.completed(2, 500_000, 9_000_000), "cold_start");
        assert_eq!(f.completed(2, 500_000, 9_000_000), "replay");
        assert!(!f.wide);
        assert_eq!(f.update(56_000, 0), "hold");
        assert_eq!(f.update(56_000, 0), "sustained");
    }

    #[test]
    fn severe_latency_or_wait_releases_the_core() {
        for (us, wait) in [(70_000, 0), (1, 4_000_000)] {
            let mut feedback = Feedback::default();
            assert_eq!(feedback.update(us, wait), "acute");
            assert!(feedback.wide);
        }
    }

    #[test]
    fn pressure_must_persist_and_recovery_has_a_deadband() {
        let mut f = Feedback::default();
        assert_eq!(f.update(55_000, 0), "hold");
        assert_eq!(f.update(54_999, 999_999), "hold");
        assert_eq!(f.update(1, 1_000_000), "hold");
        assert_eq!(f.update(55_000, 0), "sustained");
        for wait in [0, 500_000, 500_001, 0, 0] {
            assert_eq!(f.update(48_000, wait), "hold");
            assert!(f.wide);
        }
        assert_eq!(f.update(48_000, 500_000), "recovered");
        assert!(!f.wide);
        assert_eq!(f.update(55_000, 0), "hold");
    }
}
