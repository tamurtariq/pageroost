//! Linux scheduler runtime over a build, restricted to the inherited cpuset.
use super::Placement;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{fs, time::Instant};

pub(super) struct Snapshot {
    at: Instant,
    counters: Vec<u64>,
}

#[derive(Clone, Copy, Serialize)]
pub(super) struct Load {
    pub interval_ns: u64,
    pub home_permille: u64,
    pub other_permille: u64,
}

fn counters(text: &str, cpus: &[usize]) -> Result<Vec<u64>> {
    let mut lines = text.lines();
    ensure!(
        matches!(
            lines.next(),
            Some("version 15" | "version 16" | "version 17")
        ),
        "unsupported Linux schedstat layout"
    );
    let mut result = vec![None; cpus.len()];
    for line in lines {
        let mut fields = line.split_whitespace();
        let Some(cpu) = fields.next().and_then(|s| s.strip_prefix("cpu")) else {
            continue;
        };
        if let Ok(index) = cpus.binary_search(&cpu.parse()?) {
            result[index] = Some(fields.nth(6).context("missing CPU runtime")?.parse()?);
        }
    }
    result
        .into_iter()
        .map(|v| v.context("CPU went offline"))
        .collect()
}

impl Snapshot {
    pub fn read(p: &Placement) -> Result<Self> {
        let text = fs::read_to_string("/proc/schedstat")?;
        Ok(Self {
            at: Instant::now(),
            counters: counters(&text, &p.allowed)?,
        })
    }

    pub fn delta(&self, old: &Self, p: &Placement) -> Result<Load> {
        let interval_ns = self.at.duration_since(old.at).as_nanos() as u64;
        ensure!(interval_ns > 0, "invalid host observation interval");
        let home = p.siblings.as_ref().context("no sibling set")?;
        let mut used = [0u128; 2];
        for (i, cpu) in p.allowed.iter().enumerate() {
            let ns = self.counters[i]
                .checked_sub(old.counters[i])
                .context("CPU runtime regressed")?;
            // Scheduler accounting can cross a sample boundary. Bound each
            // logical CPU to one interval before averaging within a group.
            used[usize::from(!home.contains(cpu))] += ns.min(interval_ns) as u128;
        }
        let utilization =
            |sum: u128, n: usize| (1000 * sum / (interval_ns as u128 * n as u128)) as u64;
        Ok(Load {
            interval_ns,
            home_permille: utilization(used[0], home.len()),
            other_permille: utilization(used[1], p.allowed.len() - home.len()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sparse_cpus_and_missing_counters() {
        let text = "version 17\ncpu0 0 0 0 0 0 0 21 5 6\ndomain0 SMT ff\ncpu2 0 0 0 0 0 0 34 1 1";
        assert_eq!(counters(text, &[0, 2]).unwrap(), [21, 34]);
        assert!(counters(text, &[1]).is_err());
        assert!(counters("version 18", &[1]).is_err());
    }
    #[test]
    fn occupancy_is_normalized_per_allowed_thread() {
        let p = Placement {
            tid: 0,
            cpu: 0,
            allowed: vec![0, 2, 3],
            siblings: Some(vec![2, 3]),
        };
        let old = Snapshot {
            at: Instant::now(),
            counters: vec![1, 2, 3],
        };
        let mut next = Snapshot {
            at: old.at + std::time::Duration::from_nanos(100),
            counters: vec![21, 52, 200],
        };
        let load = next.delta(&old, &p).unwrap();
        assert_eq!((load.home_permille, load.other_permille), (750, 200));
        next.counters[0] = 0;
        assert!(next.delta(&old, &p).is_err());
    }
}
