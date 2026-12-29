use crate::{
    config::Inputs,
    record::{Event, Manifest, Sample},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader},
    path::Path,
};

#[derive(Debug, Serialize)]
pub struct Summary {
    pub mean_bytes: f64,
    pub gib_seconds: f64,
    pub peak_bytes: u64,
    pub peak_leaf_bytes: u64,
    pub samples: usize,
    pub missed_slots: u64,
    pub commands: u64,
    pub failed_commands: u64,
    pub passed: bool,
}

fn lines<T: DeserializeOwned>(file: &Path) -> Result<Vec<T>> {
    BufReader::new(File::open(file).with_context(|| file.display().to_string())?)
        .lines()
        .enumerate()
        .map(|(i, line)| {
            serde_json::from_str(&line?)
                .with_context(|| format!("{} line {}", file.display(), i + 1))
        })
        .collect()
}

pub fn summarize(dir: &Path) -> Result<Summary> {
    let m: Manifest = serde_json::from_slice(&fs::read(dir.join("manifest.json"))?)?;
    let inputs = Inputs::read(&dir.join("experiment.toml"))?;
    ensure!(
        m.schema == 1 && m.config_sha256 == inputs.sha256,
        "schema or config digest mismatch"
    );
    let c = &inputs.config.measurement;
    ensure!(
        crate::record::fingerprint(
            &m.config_sha256,
            &m.executable_sha256,
            m.fleet_limit_bytes,
            m.allocation_bytes
        ) == m.fingerprint,
        "experiment fingerprint mismatch"
    );
    ensure!(
        m.interval_ns == u64::from(c.fleet_sample_ms) * 1_000_000
            && m.max_gap_ns == u64::from(c.max_fleet_gap_ms) * 1_000_000
            && m.max_missing_fraction == c.max_missing_fraction,
        "manifest cadence mismatch"
    );
    let events: Vec<Event> = lines(&dir.join("events.jsonl"))?;
    let samples = lines(&dir.join("samples.jsonl"))?;
    let result = analyze(
        &events,
        &samples,
        m.interval_ns,
        m.max_gap_ns,
        m.max_missing_fraction,
    )?;
    ensure!(result.commands == 1, "M0 expects exactly one helper result");
    Ok(result)
}

pub fn analyze(
    events: &[Event],
    samples: &[Sample],
    interval: u64,
    max_gap: u64,
    max_missing: f64,
) -> Result<Summary> {
    ensure!(
        interval > 0 && max_gap >= interval && (0.0..1.).contains(&max_missing),
        "invalid sampling parameters"
    );
    if let Some(Event::Abort { reason, .. }) =
        events.iter().find(|e| matches!(e, Event::Abort { .. }))
    {
        bail!("attempt aborted: {reason}");
    }
    let [
        Event::Start { t_ns: start },
        body @ ..,
        Event::End { t_ns: end },
    ] = events
    else {
        bail!("expected start, command results and end")
    };
    ensure!(
        start < end && !body.is_empty(),
        "empty window or no commands"
    );
    let mut failed = 0;
    let mut prev = *start;
    for e in body {
        let Event::Command { t_ns, ok } = e else {
            bail!("unexpected event")
        };
        ensure!((prev..=*end).contains(t_ns), "command time out of order");
        prev = *t_ns;
        failed += u64::from(!ok);
    }
    ensure!(
        samples.first().is_some_and(|s| s.t_ns <= *start)
            && samples.last().is_some_and(|s| s.t_ns >= *end),
        "samples do not span window"
    );
    let (mut area, mut peak, mut leaf, mut missed, mut count) = (0u128, 0, 0, 0u64, 0usize);
    for w in samples.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        ensure!(a.t_ns < b.t_ns && a.slot < b.slot, "non-monotonic sample");
        let lo = a.t_ns.max(*start);
        let hi = b.t_ns.min(*end);
        if lo >= hi {
            continue;
        }
        ensure!(b.t_ns - a.t_ns <= max_gap, "fleet sample gap exceeds limit");
        ensure!(
            a.oom == 0 && b.oom == 0 && a.swap_bytes == 0 && b.swap_bytes == 0,
            "OOM or swap detected"
        );
        missed += b.slot - a.slot - 1;
        count += 1;
        // The fleet parent already includes the leaf. Do not add them.
        area += u128::from(hi - lo) * u128::from(a.fleet_bytes);
        peak = peak.max(a.fleet_bytes);
        leaf = leaf.max(a.leaf_bytes);
    }
    let expected = (end - start).div_ceil(interval);
    missed = missed.max(expected.saturating_sub(count as u64 + 1));
    ensure!(
        missed as f64 <= max_missing * (missed as f64 + count as f64),
        "missing fleet sample slots: {missed}"
    );
    Ok(Summary {
        mean_bytes: area as f64 / (end - start) as f64,
        gib_seconds: area as f64 / 1e9 / (1u64 << 30) as f64,
        peak_bytes: peak,
        peak_leaf_bytes: leaf,
        samples: count + 1,
        missed_slots: missed,
        commands: body.len() as u64,
        failed_commands: failed,
        passed: failed == 0,
    })
}
