//! Only a completed build can change the next job's placement.
use super::{
    Placement, allowed, bind,
    load::{Load, Snapshot},
};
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
    fn completed(
        &mut self,
        id: u64,
        elapsed_us: u64,
        wait_ns: u64,
        runtime_ns: u64,
        load: Option<Load>,
    ) -> &'static str {
        // A replay returns its cached cold duration even after later jobs.
        if id <= self.last_build {
            return "replay";
        }
        self.last_build = id;
        if self.cold_pending || load.is_none() {
            return self.update(elapsed_us, wait_ns);
        }
        let load = load.unwrap();
        // Ignore a slow compiler if there is no host scheduling pressure.
        let hot = load.home_permille >= 750 && load.home_permille >= load.other_permille + 300;
        let queued = wait_ns >= 1_000_000 && wait_ns.saturating_mul(20) >= runtime_ns;
        self.transition(
            wait_ns >= 4_000_000,
            hot || queued,
            !hot && wait_ns <= 500_000,
        )
    }

    fn update(&mut self, elapsed_us: u64, wait_ns: u64) -> &'static str {
        if std::mem::take(&mut self.cold_pending) {
            return "cold_start";
        }
        self.transition(
            wait_ns >= 4_000_000 || elapsed_us >= 70_000,
            wait_ns >= 1_000_000 || elapsed_us >= 55_000,
            elapsed_us <= 48_000 && wait_ns <= 500_000,
        )
    }

    fn transition(&mut self, severe: bool, pressure: bool, healthy: bool) -> &'static str {
        if self.wide {
            if healthy {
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
            if severe || pressure {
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

pub struct Sample {
    runtime: u64,
    wait: u64,
    host: Option<Snapshot>,
}

pub struct Adaptive {
    contention_aware: bool,
    placement: Placement,
    task: File,
    policy: Feedback,
}

impl Adaptive {
    pub fn new(
        pid: u32,
        placement: &Placement,
        isolate_cold_start: bool,
        contention_aware: bool,
    ) -> Result<Self> {
        let home = placement.siblings.as_ref().context("missing core mask")?;
        ensure!(
            home.len() < placement.allowed.len(),
            "adaptive placement needs multiple cores"
        );
        // Keep the original task's procfs descriptor. Do not follow a recycled
        // TID to a different process if the Firecracker worker exits.
        let task = File::open(format!("/proc/{pid}/task/{}/schedstat", placement.tid))?;
        let cpu = Self {
            contention_aware,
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

    pub fn sample(&self) -> Result<Sample> {
        let mut buf = [0; 128];
        let n = self.task.read_at(&mut buf, 0)?;
        let mut tokens = std::str::from_utf8(&buf[..n])?.split_whitespace();
        let run = tokens.next().context("missing vCPU runtime")?.parse()?;
        let wait = tokens.next().context("missing vCPU wait")?.parse()?;
        ensure!(
            allowed(self.placement.tid)? == self.mask(),
            "external vCPU affinity change"
        );
        Ok(Sample {
            runtime: run,
            wait,
            host: self
                .contention_aware
                .then(|| Snapshot::read(&self.placement))
                .transpose()?,
        })
    }

    pub fn observe(&mut self, before: Sample, id: u64, elapsed_us: u64) -> Result<Value> {
        let Sample {
            runtime,
            wait,
            host,
        } = self.sample()?;
        let load = host
            .zip(before.host)
            .map(|(end, start)| end.delta(&start, &self.placement))
            .transpose()?;
        let runtime = runtime
            .checked_sub(before.runtime)
            .context("vCPU runtime regressed")?;
        let wait = wait
            .checked_sub(before.wait)
            .context("vCPU wait regressed")?;
        let was_wide = self.policy.wide;
        let reason = self.policy.completed(id, elapsed_us, wait, runtime, load);
        if was_wide != self.policy.wide {
            bind(self.placement.tid, self.mask())?;
        }
        Ok(
            json!({"load":load,"runtime_ns":runtime, "wait_ns":wait, "elapsed_us":elapsed_us,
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
        assert_eq!(f.completed(2, 500_000, 9_000_000, 0, None), "cold_start");
        assert_eq!(f.completed(2, 500_000, 9_000_000, 0, None), "replay");
        assert!(!f.wide);
        assert_eq!(f.update(56_000, 0), "hold");
        assert_eq!(f.update(56_000, 0), "sustained");
    }

    #[test]
    fn host_evidence_gates_pressure_and_recovery() {
        let mut f = Feedback {
            cold_pending: true,
            ..Default::default()
        };
        let hot = Load {
            interval_ns: 100_000_000,
            home_permille: 750,
            other_permille: 450,
        };
        let even = Load {
            other_permille: 740,
            ..hot
        };
        let mut step = |id, wait, load| f.completed(id, 200_000, wait, 40_000_000, Some(load));
        assert_eq!(step(1, 9_000_000, hot), "cold_start");
        assert_eq!(step(2, 1_000_000, even), "hold");
        assert_eq!(step(3, 0, hot), "hold");
        assert_eq!(step(3, 0, hot), "replay");
        assert_eq!(step(4, 0, hot), "sustained");
        for id in 5..7 {
            assert_eq!(step(id, 0, even), "hold");
        }
        assert_eq!(step(7, 0, even), "recovered");
        assert_eq!(step(8, 4_000_000, even), "acute");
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
