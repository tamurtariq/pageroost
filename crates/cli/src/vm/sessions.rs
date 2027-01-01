//! Names are labels inside private jails. Only compiled-in slots select paths,
//! jailer credentials, unit names and vsock CIDs.
use super::{SLOTS, Slot, probe_slot, slot};

use anyhow::{Context, Result, bail, ensure};
use pr_protocol::Reply;
use serde_json::json;
use std::{
    fs::{self, File},
    io,
    os::{
        fd::AsRawFd,
        linux::net::SocketAddrExt,
        unix::{
            fs::{MetadataExt, OpenOptionsExt},
            net::{SocketAddr, UnixDatagram},
        },
    },
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

pub(super) fn validate(name: &str) -> Result<()> {
    ensure!(
        (1..=32).contains(&name.len())
            && name.as_bytes()[0].is_ascii_lowercase()
            && name
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            && !name
                .strip_prefix('m')
                .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())),
        "use 1-32 lowercase letters, digits or hyphens, starting with a letter. Names like m1 are reserved for slots"
    );
    Ok(())
}

pub(super) fn check_uid(s: Slot) -> Result<()> {
    // SAFETY: only inspect the nullness of the two account lookup results.
    ensure!(
        unsafe { libc::getpwuid(s.uid).is_null() && libc::getgrgid(s.uid).is_null() },
        "reserved UID/GID {} for {} already allocated",
        s.uid,
        s.name
    );
    Ok(())
}

fn label(s: Slot) -> Result<Option<String>> {
    match fs::read_to_string(Path::new(s.base).join("name")) {
        Ok(name) => {
            validate(&name)?;
            Ok(Some(name))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn resolve(id: &str) -> Result<Slot> {
    if let Ok(s) = slot(id) {
        return Ok(s);
    }
    validate(id)?;
    for s in SLOTS {
        if label(s)?.as_deref() == Some(id) {
            return Ok(s);
        }
    }
    bail!("no session named {id}. Run ./pageroost list")
}

pub(super) fn inspect(id: &str) -> Result<(Slot, Reply)> {
    let s = resolve(id)?;
    ensure!(
        !Path::new(s.base).join("agent.enabled").try_exists()?,
        "use the agent API for suspendable sessions"
    );
    ensure!(
        !super::recovery::abandoned(s)?,
        "abandoned supervisor. Inspect with recover {id}"
    );
    let guest =
        probe_slot(s).with_context(|| format!("cannot reach {id}. Run ./pageroost list"))?;
    ensure!(
        s.name == id || label(s)?.as_deref() == Some(id),
        "session changed during lookup"
    );
    Ok((s, guest))
}

pub(super) fn notify_ready() -> Result<()> {
    let socket = std::env::var("NOTIFY_SOCKET").context("missing systemd notification socket")?;
    let address = match socket.strip_prefix('@') {
        Some(name) => SocketAddr::from_abstract_name(name.as_bytes())?,
        None => SocketAddr::from_pathname(socket)?,
    };
    UnixDatagram::unbound()?.send_to_addr(b"READY=1", &address)?;
    Ok(())
}

pub(super) fn imported(id: &str) -> Result<bool> {
    Ok(Path::new(resolve(id)?.base)
        .join("workspace")
        .try_exists()?)
}

pub(super) fn start(name: &str, cache: &Path, source: Option<&Path>) -> Result<()> {
    launch(name, cache, source, std::env::args_os().skip(1), None)
}

pub(super) fn launch(
    name: &str,
    cache: &Path,
    source: Option<&Path>,
    args: impl IntoIterator<Item = std::ffi::OsString>,
    lease: Option<String>,
) -> Result<()> {
    ensure!(
        Path::new("/run/systemd/system").is_dir(),
        "named sessions require systemd. See docs/m14.md for foreground mode"
    );
    // Serialize name checks and selection through READY=1. The child also
    // reserves its slot with mkdir, so a concurrent legacy launch fails closed.
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open("/run/pageroost-create.lock")?;
    lock.lock()?;
    let mut free = None;
    for s in SLOTS {
        if Path::new(s.base).try_exists()? {
            ensure!(
                label(s)?.as_deref() != Some(name),
                "session {name} already exists in {}",
                s.name
            );
        } else if free.is_none() && check_uid(s).is_ok() {
            free = Some(s);
        }
    }
    let s = free.context("no free slot. Check ./pageroost list and ./pageroost doctor")?;
    let unit = format!("pageroost-{}.service", s.name);
    let disk = source
        .map(|dir| super::workspace::snapshot(cache, dir))
        .transpose()?;
    let result = Command::new("/usr/bin/systemd-run")
        .args(disk.as_ref().map(super::workspace::handoff))
        .args(
            lease
                .as_ref()
                .map(|v| format!("--setenv=PAGEROOST_API_LEASE={v}")),
        )
        .args(
            (lease.is_some() && super::prefault_enabled())
                .then_some("--setenv=PAGEROOST_KVM_PREFAULT=on"),
        )
        .args(lease.map(|_| restore_cpu_arg(std::env::var(RESTORE_CPU).ok().as_deref())))
        .args([
            "--quiet",
            "--collect",
            "--same-dir",
            "--expand-environment=no",
            "--service-type=notify",
            "--property=KillMode=control-group",
            "--property=TasksMax=96",
            "--property=MemoryMax=2560M",
            "--property=MemorySwapMax=0",
            "--property=TimeoutStartSec=45s",
            "--property=TimeoutStopSec=20s",
        ])
        .arg(format!("--unit={unit}"))
        .arg(format!("--setenv=PAGEROOST_MANAGED_SLOT={}", s.name))
        .arg("--")
        .arg(std::env::current_exe()?)
        .args(args)
        .status()
        .context("start systemd service")?;
    ensure!(
        result.success(),
        "failed to start {name}. Inspect journalctl -u {unit} and run ./pageroost doctor"
    );
    println!("Ready: {name} ({})", s.name);
    Ok(())
}

const RESTORE_CPU: &str = "PAGEROOST_PYTHON_RESTORE_CPU";

fn restore_cpu_arg(mode: Option<&str>) -> String {
    let value = if mode == Some("siblings") {
        "siblings"
    } else {
        "off"
    };
    format!("--setenv={RESTORE_CPU}={value}")
}

pub(super) fn sibling_restore() -> bool {
    std::env::var(RESTORE_CPU).as_deref() == Ok("siblings")
}

#[test]
fn restore_placement_is_opt_in_and_cannot_forward_other_values() {
    assert_eq!(
        restore_cpu_arg(Some("siblings")),
        "--setenv=PAGEROOST_PYTHON_RESTORE_CPU=siblings"
    );
    for mode in [None, Some(""), Some("siblings other")] {
        assert_eq!(
            restore_cpu_arg(mode),
            "--setenv=PAGEROOST_PYTHON_RESTORE_CPU=off"
        );
    }
}

pub(super) fn destroy(id: &str) -> Result<()> {
    let s = resolve(id)?;
    // Pin the original directory so an overlapping teardown and new boot can
    // never redirect the stop marker to the replacement guest.
    let dir = File::open(s.base).with_context(|| format!("no session in {}", s.name))?;
    let base = Path::new("/proc/self/fd").join(dir.as_raw_fd().to_string());
    ensure!(
        !super::recovery::abandoned(s)?,
        "abandoned supervisor. Inspect with recover {id}"
    );
    let (current, reply) = inspect(id)?;
    let saved: Reply = serde_json::from_slice(&fs::read(base.join("identity"))?)?;
    ensure!(
        s.name == current.name && reply.boot_id == saved.boot_id,
        "session changed before shutdown"
    );
    File::create_new(base.join("stopping"))?;
    let start = Instant::now();
    while dir.metadata()?.nlink() != 0 {
        ensure!(
            start.elapsed() < Duration::from_secs(7),
            "supervisor did not finish shutdown"
        );
        thread::sleep(Duration::from_millis(25));
    }
    if s.name != id {
        println!("Destroyed {id}");
    }
    Ok(())
}

pub(super) fn list(json_output: bool) -> Result<()> {
    let mut rows = Vec::new();
    if !json_output {
        println!(
            "{:<32} {:<5} {:<12} {:<9} PROFILE",
            "NAME", "SLOT", "STATE", "IMPORTED"
        );
    }
    for s in SLOTS {
        let base = Path::new(s.base);
        if !base.try_exists()? {
            continue;
        }
        let name = label(s)?.unwrap_or_else(|| s.name.into());
        let state_check = super::recovery::abandoned(s);
        let orphan = matches!(state_check, Ok(true));
        let suspended = base.join("agent.paused").try_exists()?;
        let guest = if orphan || state_check.is_err() || suspended {
            None
        } else {
            probe_slot(s).ok()
        };
        let state = if state_check.is_err() {
            "unverified"
        } else if orphan {
            "abandoned"
        } else if base.join("stopping").exists() {
            "stopping"
        } else if base.join("restore.failed").try_exists()? {
            "restore_unrecoverable"
        } else if base.join("checkpoint.json").try_exists()? {
            "checkpointed"
        } else if suspended {
            "suspended"
        } else if guest.is_some() {
            "running"
        } else {
            "unavailable"
        };
        let workspace = base.join("workspace").is_file();
        let profile = guest.as_ref().map(|g| g.profile.as_str());
        if !json_output {
            println!(
                "{name:<32} {:<5} {state:<12} {:<9} {}",
                s.name,
                if workspace { "yes" } else { "no" },
                profile.unwrap_or("-")
            );
        }
        rows.push(
            json!({"name":name,"slot":s.name,"state":state,"profile":profile,"workspace":workspace,
                         "boot_id":guest.map(|g|g.boot_id)}),
        );
    }
    if json_output {
        println!("{}", json!(rows));
    } else if rows.is_empty() {
        println!("No sessions. Start one with ./pageroost create dev-01");
    }
    Ok(())
}

pub(super) fn stats(id: &str, json_output: bool) -> Result<()> {
    let slot = resolve(id)?;
    if Path::new(slot.base).join("agent.enabled").try_exists()? {
        let row = super::api::agent_stats(slot, id)?;
        if json_output {
            println!("{row}");
        } else {
            println!(
                "{id} ({})  Suspended: {}  Checkpointed: {}  Snapshot failed: {}",
                slot.name, row["suspended"], row["checkpointed"], row["snapshot_failed"]
            );
            if let Some(reason) = row["checkpoint_deferred_reason"].as_str() {
                println!("Checkpoint deferred: {reason}");
            }
            if let Some(state) = row["state"].as_str() {
                println!("State: {state}");
            }
        }
        return Ok(());
    }
    let (s, guest) = inspect(id)?;
    let available = guest.available_kib / 1024;
    let cache = guest.activity.as_ref().map(|a| a.file_kib / 1024);
    let balloon = if guest.reporting {
        Some(crate::transport::stats(Path::new(s.root))?.actual_mib)
    } else {
        None
    };
    if json_output {
        println!(
            "{}",
            json!({"name":label(s)?.unwrap_or_else(||s.name.into()),"slot":s.name,
            "boot_id":guest.boot_id,"available_mib":available,"file_cache_mib":cache,
            "balloon_mib":balloon,"reporting":guest.reporting})
        );
    } else {
        println!("{id} ({})  Guest available: {available} MiB", s.name);
        if let Some(cache) = cache {
            println!("File cache: {cache} MiB");
        }
        if let Some(balloon) = balloon {
            println!("Balloon: {balloon} MiB");
        }
        println!("Free-page reporting: {}", guest.reporting);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_cannot_select_slots_or_paths() {
        for bad in [
            "",
            "m1",
            "m09",
            "m17",
            "../dev",
            "a/b",
            "--help",
            "a b",
            "ABC",
            "dev\n",
            "é",
            &"a".repeat(33),
        ] {
            assert!(validate(bad).is_err(), "{bad}");
        }
        for good in ["m", "dev-01", "my-project", &"z".repeat(32)] {
            validate(good).unwrap();
        }
    }
}
