use anyhow::{Result, ensure};
use clap::{Parser, Subcommand};
use pr_bench::{analysis, config::Inputs, doctor};
use std::path::PathBuf;

#[derive(Parser)]
#[command(version, about = "PageRoost memory benchmark tools")]
struct Cli {
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Validate the experiment and report all host readiness checks.
    Doctor {
        #[arg(long, default_value = "bench/mvp.toml")]
        config: PathBuf,
        #[arg(long, default_value = ".")]
        storage: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Run a bounded local cgroup accounting test (no VM required).
    Smoke {
        #[arg(long, default_value = "bench/mvp.toml")]
        config: PathBuf,
        #[arg(long, default_value = "runs/m0")]
        out: PathBuf,
    },
    /// Recompute one saved attempt offline.
    Summary { dir: PathBuf },
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    MemoryHelper,
}
fn main() -> Result<()> {
    match Cli::parse().command {
        Action::Doctor {
            config,
            storage,
            json,
        } => {
            let report = doctor::inspect(&Inputs::read(&config)?, &storage);
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                for check in &report.checks {
                    println!(
                        "{:4} {:22} {}",
                        if check.ok { "PASS" } else { "FAIL" },
                        check.name,
                        check.detail
                    );
                }
            }
            ensure!(report.ready, "host is not ready for the full benchmark");
        }
        Action::Smoke { config, out } => {
            let inputs = Inputs::read(&config)?;
            #[cfg(target_os = "linux")]
            pr_bench::linux::smoke(&inputs, &out)?;
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (inputs, out);
                anyhow::bail!("smoke requires Linux with delegated cgroup v2");
            }
        }
        Action::Summary { dir } => {
            let summary = analysis::summarize(&dir)?;
            println!("{}", serde_json::to_string_pretty(&summary)?);
            ensure!(summary.passed, "command failures recorded");
        }
        #[cfg(target_os = "linux")]
        Action::MemoryHelper => pr_bench::linux::allocate()?,
    }
    Ok(())
}
