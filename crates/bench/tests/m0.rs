use pr_bench::{
    analysis::{analyze, summarize},
    config::Inputs,
    record::{Event, Sample},
};
use std::{path::Path, process::Command};

const EXPERIMENT: &str = include_str!("../../../bench/mvp.toml");
const GOLDEN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/golden/regular");
const NS: u64 = 1_000_000_000;
const GIB: u64 = 1 << 30;

#[test]
fn config_is_strict() {
    Inputs::parse(EXPERIMENT.into()).unwrap();
    for (key, replacement) in [
        ("schema = 1", "schema = 2"),
        ("network = false", "network = true"),
        ("tick_ms = 250", "tick_ms = 0"),
        ("quantum_mib = 64", "quantum_mib = 0"),
        ("max_inflate_fraction = 0.5", "max_inflate_fraction = nan"),
        ("fleet_sample_ms = 250", "fleet_sample_ms = 0"),
        ("reserve_mib = 384", "reserve_mib = 8192"),
        ("pilot_seeds = [5, 17]", "pilot_seeds = [101, 17]"),
        ("ABDC", "AAAA"),
        ("phase_quantum_ms = 10", "phase_quantum_s = 10"),
        ("stats_interval_s = 1", "stats_interval_s = 65536"),
        ("[policy]", "[policy]\nextra = true"),
    ] {
        assert!(
            Inputs::parse(EXPERIMENT.replace(key, replacement)).is_err(),
            "accepted {replacement}"
        );
    }
}

fn samples() -> Vec<Sample> {
    include_str!("../../../tests/golden/regular/samples.jsonl")
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}
fn events(start: u64, end: u64, ok: bool) -> [Event; 3] {
    [
        Event::Start { t_ns: start },
        Event::Command { t_ns: end, ok },
        Event::End { t_ns: end },
    ]
}
#[test]
fn golden_parent_is_counted_once() {
    let s = summarize(Path::new(GOLDEN)).unwrap();
    assert_eq!(s.gib_seconds, 5.);
    assert_eq!(s.mean_bytes, 1.25 * GIB as f64);
    assert_eq!(s.peak_bytes, s.peak_leaf_bytes);
    let output = Command::new(env!("CARGO_BIN_EXE_pr-bench"))
        .args(["summary", GOLDEN])
        .output()
        .unwrap();
    assert!(output.status.success());
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("../../../tests/golden/regular/expected.json")).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
        expected
    );
}

#[test]
fn irregular_and_clipped_window() {
    let mut s = samples();
    s[4].t_ns += NS / 8;
    let report = analyze(&events(NS / 2, 2 * NS, true), &s, NS / 4, NS, 0.).unwrap();
    assert_eq!(report.gib_seconds, 2.125);
}
#[test]
fn missing_duplicate_and_misordered_samples_fail() {
    let mut s = samples();
    let e = events(0, 4 * NS, true);
    s.remove(5);
    assert!(analyze(&e, &s, NS / 4, NS, 0.01).is_err());
    assert!(analyze(&e, &s, NS / 4, NS / 4, 0.5).is_err());
    assert_eq!(analyze(&e, &s, NS / 4, NS, 0.1).unwrap().missed_slots, 1);
    s[1].t_ns = 0;
    assert!(analyze(&e, &s, NS / 4, NS, 0.5).is_err());
    assert!(analyze(&e, &s[2..], NS / 4, NS, 0.5).is_err());
}
#[test]
fn zero_window_no_commands_and_bad_results() {
    let mut s = samples();
    assert!(analyze(&events(0, 0, true), &s, NS / 4, NS, 0.).is_err());
    assert!(
        analyze(
            &[Event::Start { t_ns: 0 }, Event::End { t_ns: NS }],
            &s,
            NS / 4,
            NS,
            0.
        )
        .is_err()
    );
    let result = analyze(&events(0, NS, false), &s, NS / 4, NS, 0.).unwrap();
    assert_eq!(result.failed_commands, 1);
    assert!(!result.passed);
    s[1].oom = 1;
    assert!(analyze(&events(0, NS, true), &s, NS / 4, NS, 0.).is_err());
}
