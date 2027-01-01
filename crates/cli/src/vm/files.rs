//! Host file paths are handled only by the unprivileged client. The sudo
//! bridge can exchange bounded guest messages but never opens a host path.
use super::{Work, job, sessions};
use anyhow::{Result, ensure};
use pr_protocol::{Workspace, receive, send};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, BufRead},
    os::unix::process::CommandExt,
    path::Path,
    process::Command,
};

#[derive(clap::Args, Serialize)]
pub(super) struct Target {
    name: String,
    /// Use the invoking user's local API instead of sudo. Requires --generation.
    #[arg(long, requires = "generation")]
    agent: bool,
    /// Pin the guest boot identity returned by files or API create.
    #[arg(long)]
    generation: Option<String>,
}
#[derive(clap::Subcommand, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(super) enum Commands {
    /// List imported guest files, SHA-256 digests, generation and latest job ID.
    Files {
        #[command(flatten)]
        target: Target,
    },
    /// Compare and replace a UTF-8 guest file (16 KiB maximum). Requires --generation.
    EditFile {
        #[command(flatten)]
        target: Target,
        path: String,
        /// SHA-256 of current bytes, or "missing" to create a file.
        #[arg(long)]
        expect: String,
        /// Positive job ID shared with builds and tests. Retry with identical arguments.
        #[arg(long)]
        id: u64,
        /// Read the new content from this local file.
        #[arg(long, required_unless_present = "delete", conflicts_with = "delete")]
        from: Option<String>,
        #[arg(long)]
        delete: bool,
    },
    /// Write a new private file containing a patch or one selected guest artifact.
    Export {
        #[command(flatten)]
        target: Target,
        dest: String,
        #[arg(long, required_unless_present = "file", conflicts_with = "file")]
        patch: bool,
        /// Relative path inside the guest workspace.
        #[arg(long)]
        file: Option<String>,
    },
}

pub(super) fn run(cmd: Commands) -> Result<()> {
    // SAFETY: geteuid has no preconditions.
    ensure!(
        unsafe { libc::geteuid() } != 0,
        "run workspace commands as a normal user without sudo"
    );
    let err = Command::new("/usr/bin/python3")
        .args(["-IB", "-c", include_str!("files.py")])
        .arg(std::env::current_exe()?)
        .arg(serde_json::to_string(&cmd)?)
        .exec();
    Err(err.into())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    generation: Option<String>,
    request: Workspace,
}

pub(super) fn bridge(name: &str) -> Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut session = None;
    while !input.fill_buf()?.is_empty() {
        let mut prepare = || -> Result<_> {
            let Frame {
                generation,
                request,
            } = receive(&mut input)?;
            let (slot, info) = match session.take() {
                Some(s) => s,
                None => sessions::inspect(name)?,
            };
            ensure!(
                !Path::new(slot.base).join("agent.json").try_exists()?,
                "use --agent and --generation for leased sessions"
            );
            ensure!(
                generation.as_ref().is_none_or(|s| *s == info.boot_id),
                "stale_generation"
            );
            if matches!(request, Workspace::Edit { .. }) {
                ensure!(generation.is_some(), "missing generation");
            }
            Ok((slot, info, request))
        };
        let response = prepare()
            .map_err(|e| ("not_sent", e))
            .and_then(|(slot, info, request)| {
                let result = job(
                    Path::new(slot.root),
                    &info.boot_id,
                    Work::Workspace { request },
                );
                session = Some((slot, info));
                result.map_err(|e| {
                    let status = if e.is::<crate::transport::BeforeSend>() {
                        "not_sent"
                    } else {
                        "outcome_unknown"
                    };
                    (status, e)
                })
            });
        match response {
            Ok(out) => send(&mut output, &out)?,
            Err((code, error)) => {
                send(
                    &mut output,
                    &serde_json::json!({"bridge_error":code, "detail":format!("{error:#}")}),
                )?;
                break;
            }
        }
    }
    Ok(())
}
