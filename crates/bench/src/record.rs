//! On-disk v1 format. All monotonic times are relative to one attempt.
use crate::config::Inputs;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema: u32,
    pub attempt: String,
    pub config_sha256: String,
    pub executable_sha256: String,
    pub fingerprint: String,
    pub version: String,
    pub kernel: String,
    pub arch: String,
    pub git_revision: Option<String>,
    pub host_ram_bytes: u64,
    pub fleet_limit_bytes: u64,
    pub allocation_bytes: u64,
    pub interval_ns: u64,
    pub max_gap_ns: u64,
    pub max_missing_fraction: f64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sample {
    pub t_ns: u64,
    pub slot: u64,
    pub fleet_bytes: u64,
    pub leaf_bytes: u64,
    pub anon_bytes: u64,
    pub file_bytes: u64,
    pub kernel_bytes: u64,
    pub swap_bytes: u64,
    pub oom: u64,
    pub cpu_usec: u64,
    pub host_available_bytes: u64,
    pub host_psi_full_us: u64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    Start { t_ns: u64 },
    Command { t_ns: u64, ok: bool },
    End { t_ns: u64 },
    Abort { t_ns: u64, reason: String },
}

pub fn unique_id() -> Result<String> {
    Ok(format!(
        "{}-{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos(),
        std::process::id()
    ))
}
pub fn json_line(f: &mut File, row: &impl Serialize) -> Result<()> {
    serde_json::to_writer(&mut *f, row)?;
    f.write_all(b"\n")?;
    Ok(())
}

pub fn fingerprint(
    config_sha256: &str,
    executable_sha256: &str,
    limit: u64,
    allocation: u64,
) -> String {
    format!(
        "{:x}",
        Sha256::digest(format!(
            "m0/v1/{config_sha256}/{executable_sha256}/{limit}/{allocation}"
        ))
    )
}

impl Manifest {
    pub fn create(
        root: &Path,
        inputs: &Inputs,
        ram: u64,
        limit: u64,
        allocation: u64,
    ) -> Result<PathBuf> {
        let attempt = unique_id()?;
        fs::create_dir_all(root)?;
        let dir = root.join(&attempt);
        fs::create_dir(&dir).context("refusing to reuse an attempt")?;
        let mut binary = File::open(std::env::current_exe()?)?;
        let mut digest = Sha256::new();
        io::copy(&mut binary, &mut digest)?;
        let executable_sha256 = format!("{:x}", digest.finalize());
        let config_sha256 = inputs.sha256.clone();
        let fingerprint = fingerprint(&config_sha256, &executable_sha256, limit, allocation);
        let m = &inputs.config.measurement;
        let manifest = Self {
            schema: 1,
            attempt,
            config_sha256,
            executable_sha256,
            fingerprint,
            version: env!("CARGO_PKG_VERSION").into(),
            kernel: fs::read_to_string("/proc/sys/kernel/osrelease")?
                .trim()
                .into(),
            arch: std::env::consts::ARCH.into(),
            git_revision: std::process::Command::new("git")
                .args(["rev-parse", "--verify", "HEAD"])
                .output()
                .ok()
                .filter(|r| r.status.success())
                .map(|r| String::from_utf8_lossy(&r.stdout).trim().to_string()),
            host_ram_bytes: ram,
            fleet_limit_bytes: limit,
            allocation_bytes: allocation,
            interval_ns: u64::from(m.fleet_sample_ms) * 1_000_000,
            max_gap_ns: u64::from(m.max_fleet_gap_ms) * 1_000_000,
            max_missing_fraction: m.max_missing_fraction,
        };
        File::create_new(dir.join("experiment.toml"))?.write_all(inputs.source.as_bytes())?;
        serde_json::to_writer_pretty(File::create_new(dir.join("manifest.json"))?, &manifest)?;
        Ok(dir)
    }
}
