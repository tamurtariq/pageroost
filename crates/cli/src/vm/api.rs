//! Local agent RPC. The server stores no client state or copies of tool output.
//! Session identity and request history belong to the supervisor and guest.
mod idle;
mod lease;
mod lifecycle;
mod server;
mod snapshot;
mod writers;
pub(super) use snapshot::{resume, supervise, track};
#[cfg(test)]
mod tests;

use super::{SLOTS, Slot, Tool, Work, job, recovery, runtime_cache, sessions};
use anyhow::{Context, Result, ensure};
pub(super) use lease::install;
use lease::{Config, Gate, Lease, now};
use serde::Deserialize;
use serde_json::{Value, json};
pub(super) use server::serve;
use sha2::{Digest, Sha256};
use std::{
    path::{Component, Path, PathBuf},
    sync::Mutex,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    version: u32,
    request: Method,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Method {
    List {},
    Create {
        name: String,
        runtime: String,
        workspace: PathBuf,
        ttl_s: u32,
        idle_ms: Option<u64>,
        snapshot_ms: Option<u64>,
        #[serde(default)]
        adaptive_idle: bool,
    },
    Session {
        name: String,
        generation: String,
        action: Action,
    },
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Workspace {
        request: pr_protocol::Workspace,
    },
    Heartbeat {},
    Stats {},
    Status {},
    Suspend {},
    Resume {},
    Run {
        id: u64,
        tool: Tool,
        timeout_ms: u32,
    },
    Cancel {
        id: u64,
    },
    Destroy {},
    DiscardAbandoned {},
}

fn source(root: &Path, workspace: &Path) -> Result<PathBuf> {
    ensure!(
        !workspace.as_os_str().is_empty()
            && workspace
                .components()
                .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
            && !workspace.as_os_str().as_encoded_bytes().contains(&0),
        "invalid_workspace"
    );
    Ok(root.join(workspace))
}

fn execution(id: u64, tool: Tool, timeout_ms: u32) -> Result<Work> {
    ensure!(
        id > 0 && (1..=pr_protocol::MAX_TOOL_MS).contains(&timeout_ms),
        "invalid_request"
    );
    ensure!(matches!(tool, Tool::Build | Tool::Test), "unsupported_tool");
    Ok(Work::Exec {
        id,
        tool,
        value: 0,
        timeout_ms,
    })
}

fn describe(lease: &Lease, time: u64) -> Value {
    let mut row = json!({"name":lease.name, "generation":lease.generation, "runtime":lease.config.runtime,
           "ttl_s":lease.config.ttl_s, "idle_ms":lease.config.idle_ms, "snapshot_ms":lease.config.snapshot_ms, "remaining_ms":lease.until.saturating_sub(time)});
    if lease.config.adaptive_idle {
        row["adaptive_idle"] = json!(true);
    }
    row
}

pub(super) fn agent_stats(slot: Slot, id: &str) -> Result<Value> {
    let gate = Gate::open(slot)?;
    ensure!(slot.name == id || gate.lease.name == id, "session changed");
    if let Ok(uid) = std::env::var("SUDO_UID") {
        ensure!(uid.parse::<u32>()? == gate.lease.config.uid, "not_found");
    }
    ensure!(!recovery::abandoned(slot)?, "abandoned");
    let time = gate.admit(&gate.lease.generation)?;
    let terminal = gate.base.join("restore.failed").try_exists()?;
    stats(slot, &gate, time, terminal)
}

fn stats(slot: Slot, gate: &Gate, time: u64, terminal: bool) -> Result<Value> {
    let generation = &gate.lease.generation;
    let mut row = describe(&gate.lease, time);
    let suspended = idle::marked(gate)?;
    row["suspended"] = json!(suspended);
    let saved = snapshot::saved(gate)?;
    let failed = terminal || gate.base.join("snapshot.failed").try_exists()?;
    let reason = if suspended && !failed {
        gate.deferral()?
            .filter(|r| !saved || r == "manifest_publication")
    } else {
        None
    };
    row["checkpointed"] = json!(saved);
    row["snapshot_failed"] = json!(failed);
    row["checkpoint_deferred"] = json!(reason.is_some());
    row["checkpoint_deferred_reason"] = json!(reason);
    if terminal {
        row["suspended"] = json!(false);
        row["state"] = json!("restore_unrecoverable");
        return Ok(row);
    }
    if suspended {
        return Ok(row);
    }
    let guest = super::probe_slot(slot)?;
    ensure!(&guest.boot_id == generation, "stale_generation");
    row["available_kib"] = json!(guest.available_kib);
    row["reporting"] = json!(guest.reporting);
    row["activity"] = json!(guest.activity);
    Ok(row)
}

struct Service {
    uid: u32,
    root: PathBuf,
    cache: PathBuf,
    creating: Mutex<()>,
}

impl Service {
    fn handle(&self, input: Request) -> Result<Value> {
        ensure!(input.version == 1, "unsupported_version");
        match input.request {
            Method::List {} => {
                let mut rows = Vec::new();
                for slot in SLOTS {
                    let base = Path::new(slot.base);
                    if !base.join("agent.json").try_exists()? {
                        continue;
                    }
                    let lease = match Lease::read(base) {
                        Ok(lease) => lease,
                        Err(_) if !base.exists() => continue,
                        Err(e) => return Err(e),
                    };
                    if lease.config.uid != self.uid {
                        continue;
                    }
                    let time = now()?;
                    let mut row = describe(&lease, time);
                    row["state"] = json!(match recovery::abandoned(slot) {
                        Ok(true) => "abandoned",
                        Err(_) => "unverified",
                        _ if base.join("stopping").exists() => "stopping",
                        _ if time >= lease.until => "expired",
                        _ if base.join("restore.failed").exists() => "restore_unrecoverable",
                        _ if base.join("checkpoint.json").exists() => "checkpointed",
                        _ if base.join("agent.paused").exists() => "suspended",
                        _ => "leased",
                    });
                    rows.push(row);
                }
                Ok(json!(rows))
            }
            Method::Create {
                name,
                runtime,
                workspace,
                ttl_s,
                idle_ms,
                snapshot_ms,
                adaptive_idle,
            } => {
                sessions::validate(&name)?;
                ensure!(
                    matches!(runtime.as_str(), "c" | "cpp" | "python" | "shell"),
                    "invalid_runtime"
                );
                ensure!((2..=3600).contains(&ttl_s), "invalid_ttl");
                if let Some(delay) = idle_ms {
                    idle::validate(delay, ttl_s)?;
                }
                snapshot::validate(idle_ms, snapshot_ms, ttl_s, adaptive_idle)?;
                let path = source(&self.root, &workspace)?;
                let config = Config {
                    uid: self.uid,
                    idle_ms,
                    snapshot_ms,
                    adaptive_idle,
                    runtime: runtime.clone(),
                    ttl_s,
                    source_hash: format!(
                        "{:x}",
                        Sha256::digest(path.as_os_str().as_encoded_bytes())
                    ),
                };
                // Only one expensive import at a time. Never queue heartbeats
                // or cancellation behind a workspace snapshot.
                let _ticket = self
                    .creating
                    .try_lock()
                    .map_err(|_| anyhow::anyhow!("create_busy"))?;
                if sessions::resolve(&name).is_err() {
                    let cache = runtime_cache(self.cache.clone(), Some(&runtime))?;
                    let image = cache.join("image");
                    super::image_revision(
                        &image,
                        &std::fs::read_to_string(image.join("SHA256SUMS"))?,
                    )?;
                    // The supervisor only needs the already-open disk descriptor.
                    // Never pass a caller's path or arguments to systemd.
                    let args = vec![
                        "create".into(),
                        name.clone().into(),
                        "--cache".into(),
                        self.cache.clone().into_os_string(),
                        "--runtime".into(),
                        runtime.into(),
                        "--workspace".into(),
                        "import".into(),
                    ];
                    sessions::launch(
                        &name,
                        &cache,
                        Some(&path),
                        args,
                        Some(serde_json::to_string(&config)?),
                    )?;
                }
                let slot = sessions::resolve(&name)?;
                let gate = Gate::open(slot).context("name_conflict")?;
                ensure!(
                    gate.lease.name == name && gate.lease.config == config,
                    "name_conflict"
                );
                let time = gate.admit(&gate.lease.generation)?;
                ensure!(!recovery::abandoned(slot)?, "abandoned");
                Ok(describe(&gate.lease, time))
            }
            Method::Session {
                name,
                generation,
                action,
            } => self.session(&name, &generation, action),
        }
    }

    fn session(&self, name: &str, generation: &str, action: Action) -> Result<Value> {
        sessions::validate(name)?;
        let slot = sessions::resolve(name).context("not_found")?;
        let mut gate = Gate::open(slot).context("not_found")?;
        ensure!(
            gate.lease.name == name && gate.lease.config.uid == self.uid,
            "not_found"
        );
        ensure!(gate.lease.generation == generation, "stale_generation");
        if matches!(action, Action::DiscardAbandoned {}) {
            ensure!(recovery::abandoned(slot)?, "still_running");
            recovery::checked_recover(name, true, Some(generation))?;
            return Ok(json!({"discarded":true}));
        }
        ensure!(!recovery::abandoned(slot)?, "abandoned");
        let time = gate.admit(generation)?;
        let root = Path::new(slot.root);
        let mut restored = None;
        let terminal = gate.base.join("restore.failed").try_exists()?;
        if terminal {
            match action {
                Action::Destroy {} => {
                    lease::await_removal(gate.stop()?)?;
                    return Ok(json!({"destroyed":true}));
                }
                Action::Stats {} => {}
                _ => anyhow::bail!("restore_unrecoverable"),
            }
        }
        if snapshot::saved(&gate)? {
            match &action {
                Action::Run {
                    id,
                    tool,
                    timeout_ms,
                } => {
                    execution(*id, *tool, *timeout_ms)?;
                }
                Action::Resume {} | Action::Status {} => {}
                Action::Destroy {} => {
                    lease::await_removal(gate.stop()?)?;
                    return Ok(json!({"destroyed":true}));
                }
                Action::Suspend {} => {
                    return Ok(
                        json!({"generation":generation,"suspended":true,"checkpointed":true}),
                    );
                }
                _ => {}
            }
            if matches!(
                action,
                Action::Workspace { .. }
                    | Action::Run { .. }
                    | Action::Status {}
                    | Action::Resume {}
            ) {
                let start = std::time::Instant::now();
                gate = snapshot::request(slot, gate)?;
                restored = Some(start);
            }
        }
        match action {
            Action::Workspace { request } => {
                let flight = gate.flight()?;
                let woke = idle::wake(&gate, slot)?.is_some() || restored.is_some();
                let enabled = gate.lease.config.idle_ms.is_some();
                gate.admit(generation)?;
                drop(gate);
                let out = job(root, generation, Work::Workspace { request });
                if enabled {
                    idle::touch(&flight).context("outcome_unknown")?;
                }
                let mut data = json!(out.context("outcome_unknown")?);
                data["woke"] = woke.into();
                Ok(data)
            }
            Action::Heartbeat {} => {
                gate.lease.renew(&gate.base, time)?;
                Ok(describe(&gate.lease, time))
            }
            Action::Stats {} => stats(slot, &gate, time, terminal),
            Action::Destroy {} => {
                let _flight = gate.flight()?;
                idle::wake(&gate, slot)?;
                ensure!(
                    job(root, generation, Work::Status)?.active.is_none(),
                    "busy"
                );
                let dir = gate.stop()?;
                lease::await_removal(dir)?;
                Ok(json!({"destroyed":true}))
            }
            Action::Run {
                id,
                tool,
                timeout_ms,
            } => {
                let work = execution(id, tool, timeout_ms)?;
                let flight = gate.flight()?;
                idle::wake(&gate, slot)?;
                let enabled = gate.lease.config.idle_ms.is_some();
                gate.admit(generation)?;
                drop(gate);
                // PID 1 remembers the exact request, reply and a high-water mark.
                // Explicit retry with the same ID is safe even after server death.
                let out = job(root, generation, work);
                if enabled {
                    idle::touch(&flight).context("outcome_unknown")?;
                }
                Ok(json!(out.context("outcome_unknown")?))
            }
            Action::Cancel { id } => {
                ensure!(id > 0, "invalid_request");
                if idle::marked(&gate)? {
                    return Ok(json!({"id":id,"boot_id":generation,"state":"not_running"}));
                }
                Ok(json!(job(root, generation, Work::Cancel { id })?))
            }
            Action::Suspend {} => {
                let _flight = gate.flight()?;
                idle::suspend(&gate, slot)?;
                Ok(json!({"generation":generation,"suspended":true}))
            }
            Action::Resume {} | Action::Status {} => {
                let (status, mut us) = match idle::wake(&gate, slot)? {
                    Some((out, us)) => (out, Some(us)),
                    None => (job(root, generation, Work::Status)?, None),
                };
                if let Some(start) = restored {
                    us = Some(start.elapsed().as_micros() as u64);
                }
                if gate.lease.config.idle_ms.is_some()
                    && (us.is_some() || matches!(action, Action::Resume {}))
                {
                    idle::touch(
                        &std::fs::File::options()
                            .write(true)
                            .open(gate.base.join("agent.flight"))?,
                    )?;
                }
                let mut row = json!(status);
                if let Some(us) = us {
                    row["resume_us"] = json!(us);
                }
                Ok(row)
            }
            Action::DiscardAbandoned {} => unreachable!(),
        }
    }
}
