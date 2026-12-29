//! Versioned benchmark inputs. All durations and sizes carry units in the schema.
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

pub const MIB: u64 = 1 << 20;
pub const VMM: &str = "v1.19.0";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub schema: u32,
    pub experiment: String,
    pub firecracker: String,
    pub arch: String,
    pub profile: String,
    pub host: Host,
    pub guest: Guest,
    pub arms: BTreeMap<String, Arm>,
    pub balloon: Balloon,
    pub policy: Policy,
    pub measurement: Measurement,
    pub capacity: Capacity,
    pub decision: Decision,
    pub trace: Trace,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Host {
    pub reference_ram_gib: u32,
    pub fleet_max_mib: u32,
    pub fleet_swap_max_mib: u32,
    pub min_host_available_mib: u32,
    pub distress_seconds: u32,
    pub max_full_psi_fraction: f64,
    pub psi_window_s: u32,
    pub min_disk_free_mib: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Guest {
    pub vcpus: u32,
    pub ram_mib: u32,
    pub vsock_port: u32,
    pub boot_timeout_s: u32,
    pub swap: bool,
    pub network: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Arm {
    pub device: bool,
    pub reporting: bool,
    pub policy: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Balloon {
    pub initial_mib: u32,
    pub deflate_on_oom: bool,
    pub stats_interval_s: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub tick_ms: u32,
    pub quiet_ms: u32,
    pub wait_ttl_ms: u32,
    pub guest_probe_ms: u32,
    pub max_probe_age_ms: u32,
    pub min_quiet_probes: u32,
    pub guest_floor_mib: u32,
    pub reserve_mib: u32,
    pub low_available_mib: u32,
    pub max_inflate_fraction: f64,
    pub quantum_mib: u32,
    pub min_target_mib: u32,
    pub tolerance_mib: u32,
    pub stall_ms: u32,
    pub inflate_timeout_ms: u32,
    pub wake_poll_ms: u32,
    pub wake_timeout_ms: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Measurement {
    pub fleet_sample_ms: u32,
    pub leaf_sample_ms: u32,
    pub pss_sample_s: u32,
    pub max_missing_fraction: f64,
    pub max_fleet_gap_ms: u32,
    pub fixed_sessions: u32,
    pub cycle_s: u32,
    pub warmup_cycles: u32,
    pub pilot_cycles: u32,
    pub measured_cycles: u32,
    pub deadline_ms: u32,
    pub pilot_seeds: Vec<u32>,
    pub holdout_seeds: Vec<u32>,
    pub arm_orders: Vec<String>,
    pub bootstrap_samples: u32,
    pub bootstrap_seed: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capacity {
    pub coarse_sessions: Vec<u32>,
    pub fine_step: u32,
    pub screen_cycles: u32,
    pub screen_seeds: Vec<u32>,
    pub confirm_seeds: Vec<u32>,
    pub max_p99_ratio_vs_b8: f64,
    pub min_on_time_fraction: f64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub min_savings_vs_b: f64,
    pub max_p99_ratio_vs_b: f64,
    pub max_cpu_ratio_vs_b: f64,
    pub min_capacity_ratio_vs_b: f64,
    pub stretch_capacity_ratio_vs_b: f64,
    pub min_savings_vs_d: f64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trace {
    pub id: String,
    pub offset_s: Vec<u32>,
    pub tools: Vec<String>,
    pub after_exit: Vec<String>,
    pub burst_mib: u32,
    pub fixture_mib: u32,
    pub phase_quantum_ms: u32,
}

pub struct Inputs {
    pub config: Config,
    pub source: String,
    pub sha256: String,
}
impl Inputs {
    pub fn read(path: &Path) -> Result<Self> {
        Self::parse(fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?)
    }
    pub fn parse(source: String) -> Result<Self> {
        let config: Config = toml::from_str(&source).context("parse experiment TOML")?;
        config.validate()?;
        let sha256 = format!("{:x}", Sha256::digest(source.as_bytes()));
        Ok(Self {
            config,
            source,
            sha256,
        })
    }
}

fn distinct(values: &[u32]) -> bool {
    !values.is_empty() && values.iter().collect::<BTreeSet<_>>().len() == values.len()
}
fn fraction(x: f64) -> bool {
    x > 0. && x <= 1.
}
fn ratio(x: f64) -> bool {
    x.is_finite() && x >= 1.
}

impl Config {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.schema == 1 && self.arch == "x86_64" && self.firecracker == VMM,
            "expected schema 1, x86_64 and Firecracker {VMM}"
        );
        ensure!(
            [&self.experiment, &self.profile, &self.trace.id]
                .iter()
                .all(|s| !s.trim().is_empty()),
            "blank profile, experiment or trace ID"
        );
        let h = &self.host;
        ensure!(
            h.fleet_max_mib > 0
                && h.fleet_swap_max_mib == 0
                && h.min_host_available_mib > 0
                && u64::from(h.fleet_max_mib) + u64::from(h.min_host_available_mib)
                    <= u64::from(h.reference_ram_gib) * 1024
                && h.min_disk_free_mib > 0,
            "invalid host budget or reserve"
        );
        ensure!(
            (1..=300).contains(&h.distress_seconds)
                && (1..=300).contains(&h.psi_window_s)
                && fraction(h.max_full_psi_fraction),
            "invalid host watchdog settings"
        );
        let g = &self.guest;
        ensure!(
            (1..=32).contains(&g.vcpus)
                && g.ram_mib <= h.fleet_max_mib
                && g.vsock_port > 0
                && g.vsock_port < u32::MAX
                && g.boot_timeout_s > 0
                && !g.swap
                && !g.network,
            "invalid offline guest"
        );
        ensure!(self.arms.len() == 4, "exactly four benchmark arms required");
        for (id, policy) in [
            ("A", "off"),
            ("B", "off"),
            ("C", "declared-wait"),
            ("D", "timer"),
        ] {
            ensure!(
                self.arms.get(id).is_some_and(|a| a.device == (id != "A")
                    && a.reporting == a.device
                    && a.policy == policy),
                "invalid arm {id}"
            );
        }
        let b = &self.balloon;
        ensure!(
            b.initial_mib == 0 && b.deflate_on_oom && (1..=65535).contains(&b.stats_interval_s),
            "invalid balloon settings"
        );
        let p = &self.policy;
        ensure!(
            p.tick_ms > 0
                && p.tick_ms <= p.quiet_ms
                && p.quiet_ms < p.wait_ttl_ms
                && p.guest_probe_ms > 0
                && p.guest_probe_ms <= p.max_probe_age_ms
                && p.min_quiet_probes >= 2
                && p.stall_ms > 0
                && p.stall_ms <= p.inflate_timeout_ms
                && p.wake_poll_ms > 0
                && p.wake_poll_ms <= p.wake_timeout_ms,
            "invalid policy timing"
        );
        ensure!(
            p.low_available_mib > 0
                && p.low_available_mib < p.reserve_mib
                && p.reserve_mib <= p.guest_floor_mib
                && p.guest_floor_mib < g.ram_mib
                && fraction(p.max_inflate_fraction)
                && p.quantum_mib > 0
                && p.min_target_mib.is_multiple_of(p.quantum_mib)
                && p.tolerance_mib < p.min_target_mib
                && p.min_target_mib <= g.ram_mib - p.guest_floor_mib
                && f64::from(p.min_target_mib) <= f64::from(g.ram_mib) * p.max_inflate_fraction,
            "invalid policy memory bounds"
        );
        let m = &self.measurement;
        ensure!(
            (10..=1000).contains(&m.fleet_sample_ms)
                && m.leaf_sample_ms >= m.fleet_sample_ms
                && m.max_fleet_gap_ms >= m.fleet_sample_ms
                && m.pss_sample_s > 0
                && (0.0..1.).contains(&m.max_missing_fraction),
            "invalid sample cadence or gap tolerance"
        );
        ensure!(
            m.fixed_sessions > 0
                && m.cycle_s > 0
                && m.warmup_cycles > 0
                && m.pilot_cycles > 0
                && m.measured_cycles > 0
                && m.deadline_ms > 0
                && m.bootstrap_samples > 0
                && u64::from(m.cycle_s) * u64::from(m.measured_cycles) <= u64::MAX / 1_000_000_000,
            "invalid measurement size or timing"
        );
        ensure!(
            distinct(&m.pilot_seeds)
                && distinct(&m.holdout_seeds)
                && !m.pilot_seeds.iter().any(|x| m.holdout_seeds.contains(x)),
            "duplicate, empty or overlapping seeds"
        );
        ensure!(
            m.arm_orders.len() == 4
                && m.holdout_seeds.len().is_multiple_of(4)
                && m.arm_orders.iter().all(|s| s.len() == 4
                    && s.bytes().collect::<BTreeSet<_>>() == BTreeSet::from(*b"ABCD"))
                && (0..4).all(|i| m
                    .arm_orders
                    .iter()
                    .map(|s| s.as_bytes()[i])
                    .collect::<BTreeSet<_>>()
                    .len()
                    == 4)
                && m.arm_orders
                    .iter()
                    .flat_map(|s| s.as_bytes().windows(2))
                    .collect::<BTreeSet<_>>()
                    .len()
                    == 12,
            "unbalanced arm orders"
        );
        let c = &self.capacity;
        ensure!(
            c.coarse_sessions.first() == Some(&m.fixed_sessions)
                && c.coarse_sessions.windows(2).all(|w| w[0] < w[1])
                && c.fine_step == 1
                && c.screen_cycles > 0
                && distinct(&c.screen_seeds)
                && distinct(&c.confirm_seeds)
                && c.screen_seeds.iter().all(|x| m.pilot_seeds.contains(x))
                && c.confirm_seeds.iter().all(|x| m.holdout_seeds.contains(x))
                && ratio(c.max_p99_ratio_vs_b8)
                && c.min_on_time_fraction == 1.,
            "invalid capacity search"
        );
        let d = &self.decision;
        ensure!(
            fraction(d.min_savings_vs_b)
                && fraction(d.min_savings_vs_d)
                && [
                    d.max_p99_ratio_vs_b,
                    d.max_cpu_ratio_vs_b,
                    d.min_capacity_ratio_vs_b,
                    d.stretch_capacity_ratio_vs_b
                ]
                .into_iter()
                .all(ratio)
                && d.stretch_capacity_ratio_vs_b >= d.min_capacity_ratio_vs_b,
            "invalid decision thresholds"
        );
        let t = &self.trace;
        ensure!(
            !t.tools.is_empty()
                && t.tools.len() == t.offset_s.len()
                && t.tools.len() == t.after_exit.len()
                && t.offset_s.windows(2).all(|w| w[0] < w[1])
                && t.offset_s.iter().all(|&x| x < m.cycle_s)
                && t.tools.iter().all(|x| matches!(
                    x.as_str(),
                    "edit" | "search" | "build" | "test" | "verify" | "burst"
                ))
                && t.after_exit
                    .iter()
                    .all(|x| matches!(x.as_str(), "none" | "model" | "user"))
                && t.burst_mib > 0
                && t.burst_mib < g.ram_mib
                && t.fixture_mib > 0
                && t.phase_quantum_ms > 0
                && (u64::from(m.cycle_s) * 1000).is_multiple_of(u64::from(t.phase_quantum_ms)),
            "invalid trace schedule or fixture"
        );
        Ok(())
    }
}
