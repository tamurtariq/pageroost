use crate::config::Inputs;
use serde::Serialize;
use std::path::Path;

#[derive(Serialize)]
pub struct Check {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
}

#[derive(Serialize)]
pub struct Report {
    pub ready: bool,
    pub config_sha256: String,
    pub checks: Vec<Check>,
}

pub fn inspect(inputs: &Inputs, storage: &Path) -> Report {
    let mut checks = vec![
        Check {
            name: "config",
            ok: true,
            detail: format!(
                "{} schema {}",
                inputs.config.experiment, inputs.config.schema
            ),
        },
        Check {
            name: "platform",
            ok: cfg!(all(target_os = "linux", target_arch = "x86_64")),
            detail: format!(
                "{}-{} (requires Linux x86_64)",
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
        },
    ];
    #[cfg(target_os = "linux")]
    crate::linux::preflight(&mut checks, &inputs.config, storage);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = storage;
        checks.push(Check {
            name: "linux probes",
            ok: false,
            detail: "KVM, cgroup v2, PSI, procfs, storage and VMM checks require a Linux host"
                .into(),
        });
    }
    Report {
        ready: checks.iter().all(|c| c.ok),
        config_sha256: inputs.sha256.clone(),
        checks,
    }
}
