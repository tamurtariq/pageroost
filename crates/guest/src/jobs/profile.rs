//! Boot-scoped, bounded telemetry. Missing counters are never reported as zero.
use pr_protocol::Outcome;
use serde::{Deserialize, Serialize};
use std::{collections::VecDeque, fs, time::Instant};

#[derive(Serialize, Deserialize)]
struct Phase {
    phase: String,
    elapsed_us: u64,
    user_us: u64,
    system_us: u64,
    minor: u64,
    major: u64,
}

#[derive(Serialize)]
pub(super) struct Build {
    id: u64,
    cold: bool,
    elapsed_us: u64,
    phases: Option<Vec<Phase>>,
    root: Option<Disk>,
    work: Option<Disk>,
}

#[derive(Serialize, Debug, PartialEq)]
pub(super) struct Disk {
    reads: u64,
    sectors_read: u64,
    writes: u64,
    sectors_written: u64,
}

impl Disk {
    fn parse(raw: &str) -> Option<Self> {
        let mut cols = raw.split_whitespace();
        Some(Self {
            reads: cols.next()?.parse().ok()?,
            sectors_read: cols.nth(1)?.parse().ok()?,
            writes: cols.nth(1)?.parse().ok()?,
            sectors_written: cols.nth(1)?.parse().ok()?,
        })
    }

    fn delta(self, old: Self) -> Option<Self> {
        Some(Self {
            reads: self.reads.checked_sub(old.reads)?,
            sectors_read: self.sectors_read.checked_sub(old.sectors_read)?,
            writes: self.writes.checked_sub(old.writes)?,
            sectors_written: self.sectors_written.checked_sub(old.sectors_written)?,
        })
    }
}

pub(super) fn snapshot() -> [Option<Disk>; 2] {
    ["vda", "vdb"]
        .map(|dev| Disk::parse(&fs::read_to_string(format!("/sys/block/{dev}/stat")).ok()?))
}

pub(super) fn record(
    history: &mut VecDeque<Build>,
    out: &mut Outcome,
    before: [Option<Disk>; 2],
    start: Instant,
) {
    let [a, b] = before;
    let [c, d] = snapshot();
    let phases = out
        .stdout
        .lines()
        .map(serde_json::from_str::<Phase>)
        .collect::<Result<Vec<_>, _>>()
        .ok()
        .filter(|p| p.len() <= 3 && p.iter().all(|x| matches!(x.phase.as_str(), "Gcc" | "Link")));
    if phases.is_some() {
        out.stdout.clear();
    }
    if history.len() == 96 {
        history.pop_front();
    }
    out.elapsed_us = start.elapsed().as_micros() as u64;
    history.push_back(Build {
        id: out.id,
        cold: history.is_empty(),
        elapsed_us: out.elapsed_us,
        phases,
        root: c.zip(a).and_then(|(end, start)| end.delta(start)),
        work: d.zip(b).and_then(|(end, start)| end.delta(start)),
    });
}

pub(super) fn page(history: &VecDeque<Build>, after: u64) -> String {
    // Bound even an escaped JSON reply well below the 64 KiB frame limit.
    serde_json::to_string(
        &history
            .iter()
            .filter(|b| b.id > after)
            .take(16)
            .collect::<Vec<_>>(),
    )
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn block_counters_ignore_merges_and_time() {
        let disk = |r| Disk::parse(r).unwrap();
        assert_eq!(
            disk("3 12 100 0 2 3 40 0").delta(disk("2 3 80 4 2 1 40")),
            Some(Disk {
                reads: 1,
                sectors_read: 20,
                writes: 0,
                sectors_written: 0
            })
        );
        assert!(disk("0 0 0 0 0 0 0").delta(disk("1 0 0 0 0 0 0")).is_none());
        assert!(Disk::parse("1 0 1").is_none());
    }
    #[test]
    fn pages_are_exclusive_and_eviction_does_not_reset_cold_state() {
        let mut history = VecDeque::new();
        for id in 1..=97 {
            record(
                &mut history,
                &mut Outcome {
                    id,
                    ..Default::default()
                },
                [None, None],
                Instant::now(),
            );
            assert_eq!(history.back().unwrap().cold, id == 1);
        }
        assert_eq!(history.len(), 96);
        let page: serde_json::Value = serde_json::from_str(&page(&history, 3)).unwrap();
        assert_eq!(page.as_array().unwrap().len(), 16);
        assert_eq!(page[0]["id"], 4);
    }
}
