mod api;
mod doctor;
mod files;
mod recovery;
mod sessions;
mod workspace;

use crate::controller::{Actor, Config, Control, submit};
use crate::transport::{Mode, configure, job, ready, request, verify};
use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand};
use pr_protocol::{Action as Work, CODING, Op, PROFILE, Reply, Tool};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, DirBuilder, File, Permissions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, chown},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
struct Slot {
    base: &'static str,
    root: &'static str,
    uid: u32,
    cid: u32,
    name: &'static str,
}
// Fixed identifiers keep paths, vsock CIDs and credentials outside caller control.
macro_rules! fleet_slot {
    ($n:literal) => {
        Slot {
            base: concat!("/srv/pageroost-m", stringify!($n)),
            root: concat!(
                "/srv/pageroost-m",
                stringify!($n),
                "/firecracker/m",
                stringify!($n),
                "/root"
            ),
            uid: 61122 + $n,
            cid: 51 + $n,
            name: concat!("m", stringify!($n)),
        }
    };
}
const SLOTS: [Slot; 8] = [
    fleet_slot!(1),
    fleet_slot!(2),
    fleet_slot!(3),
    fleet_slot!(4),
    fleet_slot!(5),
    fleet_slot!(6),
    fleet_slot!(7),
    fleet_slot!(8),
];
const FIRST: Slot = SLOTS[0];

fn slot(id: &str) -> Result<Slot> {
    SLOTS
        .iter()
        .copied()
        .find(|s| s.name == id)
        .with_context(|| format!("unknown slot {id}"))
}

#[cfg(test)]
#[test]
fn isolated_slots() {
    use std::collections::HashSet;
    let mut uids = HashSet::new();
    let mut cids = HashSet::new();
    for n in 1..=8 {
        let s = slot(&format!("m{n}")).unwrap();
        assert!(uids.insert(s.uid) && cids.insert(s.cid));
        assert_eq!(s.base, format!("/srv/pageroost-m{n}"));
        assert_eq!(s.root, format!("{}/firecracker/m{n}/root", s.base));
    }
    for malformed in ["m0", "m9", "m01", "../m1", "m1/", "m-2", ""] {
        assert!(slot(malformed).is_err());
    }
}
// A research build pins its own VMM at compile time. No runtime digest overrides.
const M45_PIN: Option<&str> = if cfg!(feature = "kvm-prefault") {
    option_env!("PAGEROOST_M45_FC_SHA256")
} else {
    None
};
const COMPACT_PIN: Option<&str> = if cfg!(feature = "compact-vmm") {
    option_env!("PAGEROOST_COMPACT_FC_SHA256")
} else {
    None
};
const FC: &str = match (M45_PIN, COMPACT_PIN) {
    (Some(_), Some(_)) => panic!("choose just one research VMM"),
    (Some(pin), None) | (None, Some(pin)) => {
        assert!(valid_pin(pin), "expected 64 lowercase hex digits for VMM");
        pin
    }
    (None, None) => "2f356bb4eeb6b2a2d7985825f68d88025a15d61b3018143c641c692de9da7c7a",
};

const fn valid_pin(pin: &str) -> bool {
    let bytes = pin.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !matches!(bytes[i], b'0'..=b'9' | b'a'..=b'f') {
            return false;
        }
        i += 1;
    }
    i == 64
}

fn prefault_requested(pinned: bool, mode: Option<&str>) -> bool {
    pinned && mode == Some("on")
}

fn prefault_enabled() -> bool {
    prefault_requested(
        M45_PIN.is_some(),
        std::env::var("PAGEROOST_KVM_PREFAULT").ok().as_deref(),
    )
}

#[test]
fn prefault_requires_pinned_build_and_exact_opt_in() {
    assert!(valid_pin(FC));
    for pin in ["", "abc", &"A".repeat(64), &"g".repeat(64)] {
        assert!(!valid_pin(pin));
    }
    assert!(prefault_requested(true, Some("on")));
    assert!(!prefault_requested(false, Some("on")));
    for mode in [None, Some("off"), Some("ON"), Some("on ")] {
        assert!(!prefault_requested(true, mode));
    }
}
const JAILER: &str = "774afbfb220a3eceadaf33175076ae7cfcfb00ddef9d862091b0f56ab1eb51d6";
static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn stop(_: i32) {
    STOP.store(true, Ordering::Relaxed);
}

const RUNTIMES: [&str; 5] = ["c", "cpp", "python", "shell", "benchmark"];

fn image_revision(image: &Path, sums: &str) -> Result<String> {
    const REV: &str = env!("PAGEROOST_REVISION");
    ensure!(
        REV != "unknown",
        "unidentified host build, rebuild from a Git checkout or release archive"
    );
    let data = fs::read(image.join("source-revision"))
        .context("guest revision missing, rebuild this runtime with ./pageroost init")?;
    let expected = format!("{:x}  source-revision", Sha256::digest(&data));
    ensure!(
        sums.lines().any(|line| line == expected),
        "guest revision checksum mismatch"
    );
    let sha = std::str::from_utf8(&data)?.trim_end();
    ensure!(
        sha == REV,
        "guest revision {sha} differs from host {REV}, rebuild this runtime with ./pageroost init"
    );
    Ok(sha.to_owned())
}

#[test]
fn guest_revision_must_be_present_verified_and_current() -> Result<()> {
    let image = std::env::temp_dir().join(format!("pr-revision-{}", std::process::id()));
    fs::create_dir(&image)?;
    let marker = image.join("source-revision");
    assert!(image_revision(&image, "").is_err());
    let revision = env!("PAGEROOST_REVISION");
    fs::write(&marker, format!("{revision}\n"))?;
    let sums = format!("{}  source-revision", sha(&marker)?);
    if revision != "unknown" {
        assert_eq!(image_revision(&image, &sums)?, revision);
    }
    fs::write(&marker, "different\n")?;
    assert!(
        image_revision(&image, &sums)
            .unwrap_err()
            .to_string()
            .contains(if revision == "unknown" {
                "unidentified"
            } else {
                "checksum"
            })
    );
    let other = format!("{}  source-revision", sha(&marker)?);
    assert!(image_revision(&image, &other).is_err());
    fs::remove_dir_all(image)?;
    Ok(())
}

fn runtime_cache(mut cache: PathBuf, runtime: Option<&str>) -> Result<PathBuf> {
    let Some(runtime) = runtime else {
        return Ok(cache);
    };
    ensure!(RUNTIMES.contains(&runtime), "invalid runtime");
    if runtime != "c" {
        cache = cache.join("runtimes").join(runtime);
    }
    let image = cache.join("image");
    let marker = image.join("runtime");
    let hint = || format!("run ./pageroost init --runtime {runtime} first");
    ensure!(
        fs::read_to_string(&marker).with_context(hint)? == format!("{runtime}\n"),
        "runtime mismatch"
    );
    let expected = format!("{}  runtime", sha(&marker)?);
    ensure!(
        fs::read_to_string(image.join("SHA256SUMS"))?
            .lines()
            .any(|s| s == expected),
        "runtime checksum mismatch"
    );
    Ok(cache)
}

#[derive(Parser)]
#[command(
    version = env!("PAGEROOST_VERSION"),
    about = "PageRoost guest supervisor (Linux, trusted images only)"
)]
struct Cli {
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    #[command(flatten)]
    Files(files::Commands),
    #[command(hide = true)]
    WorkspaceBridge {
        name: String,
    },
    /// Serve the local v1 agent API for the invoking account.
    Serve {
        /// Only import relative project paths below this trusted directory.
        #[arg(long)]
        workspace_root: PathBuf,
        #[arg(long)]
        cache: PathBuf,
    },
    /// Check KVM, systemd, slot availability and guest files without booting.
    Doctor {
        /// Check an explicitly prepared runtime.
        #[arg(long, value_parser = RUNTIMES)]
        runtime: Option<String>,
        /// Guest cache. The ./pageroost launcher supplies this automatically.
        #[arg(long)]
        cache: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Show named and foreground sessions, including unavailable slots.
    #[command(visible_alias = "ls")]
    List {
        #[arg(long)]
        json: bool,
    },
    /// Show guest available memory, cache and balloon size.
    Stats {
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// Start a named background coding guest. Without NAME, supervise in the foreground.
    Create {
        /// Lowercase letters, digits and hyphens, starting with a letter.
        #[arg(conflicts_with = "id")]
        name: Option<String>,
        /// Select a prepared guest toolchain (C by default).
        #[arg(long, value_parser = RUNTIMES)]
        runtime: Option<String>,
        /// Copy a trusted local project into a new named session.
        #[arg(long, requires = "name", value_name = "DIR")]
        workspace: Option<PathBuf>,
        /// Explicit foreground slot (m1 through m8, default m1).
        #[arg(long)]
        id: Option<String>,
        #[arg(long, value_enum, default_value = "reporting")]
        mode: Mode,
        #[arg(long, value_enum, default_value = "off")]
        policy: Control,
        /// Reuse one ordered vsock stream per supervisor (M7 guest required).
        #[arg(long, env = "PAGEROOST_PERSISTENT_VSOCK")]
        persistent_vsock: bool,
        /// Bind single-vCPU guests by slot, using distinct cores before SMT siblings.
        #[arg(long, env = "PAGEROOST_SPREAD_VCPUS")]
        spread_vcpus: bool,
        /// Let the vCPU use any allowed SMT sibling of its selected core.
        #[arg(long, env = "PAGEROOST_ALLOW_SIBLINGS", requires = "spread_vcpus")]
        allow_siblings: bool,
        /// Limit concurrent builds and stagger admissions across static sibling sessions.
        #[arg(long, env = "PAGEROOST_LIMIT_BUILDS", requires = "allow_siblings")]
        limit_builds: bool,
        /// Borrow extra build permits when waiting costs more than estimated contention.
        #[arg(long, env = "PAGEROOST_ADAPTIVE_ADMISSION", requires = "limit_builds")]
        adaptive_admission: bool,
        /// Start on a core's SMT siblings and relax affinity under build pressure.
        #[arg(long, env = "PAGEROOST_ADAPTIVE_CPU", conflicts_with_all = ["spread_vcpus", "allow_siblings"])]
        adaptive_cpu: bool,
        /// Exclude the first successful build from adaptive CPU feedback.
        #[arg(long, env = "PAGEROOST_ISOLATE_COLD_START", requires = "adaptive_cpu")]
        isolate_cold_start: bool,
        /// Use host scheduler contention instead of elapsed build time for placement.
        #[arg(
            long,
            env = "PAGEROOST_CONTENTION_AWARE",
            requires = "isolate_cold_start"
        )]
        contention_aware: bool,
        /// Adaptive balloon ceiling in MiB (128..1024, increments of 64).
        #[arg(long)]
        max_balloon_mib: Option<u64>,
        /// Adaptive quiet interval before reclaim (3000..29750 ms).
        #[arg(long)]
        idle_ms: Option<u64>,
        /// Defaults to offline-coding-v1 for named sessions and minimal-v1 otherwise.
        #[arg(long)]
        profile: Option<String>,
        /// Guest cache. The ./pageroost launcher supplies this automatically.
        #[arg(long)]
        cache: PathBuf,
    },
    /// Set the example project's numeric value.
    Edit {
        id: String,
        value: u32,
    },
    /// Build the imported project or the bundled example.
    Build {
        id: String,
        #[arg(long,default_value_t=10_000, value_parser=clap::value_parser!(u32).range(1..=120_000))]
        timeout_ms: u32,
    },
    /// Run project tests. Supply VALUE only for the bundled example.
    Test {
        id: String,
        value: Option<u32>,
        #[arg(long,default_value_t=10_000, value_parser=clap::value_parser!(u32).range(1..=120_000))]
        timeout_ms: u32,
    },
    /// Run a fixed offline workload inside a live guest and print JSON.
    Exec {
        id: String,
        #[arg(long)]
        tool: String,
        #[arg(long, default_value_t = 0)]
        value: u32,
        #[arg(long)]
        request_id: Option<u64>,
        #[arg(long, default_value_t = 10000)]
        timeout_ms: u32,
    },
    Cancel {
        id: String,
        request_id: u64,
    },
    WaitBegin {
        id: String,
        epoch: u64,
    },
    WaitEnd {
        id: String,
        epoch: u64,
    },
    Status {
        id: String,
    },
    /// Query the running guest through vsock.
    Inspect {
        #[arg(default_value = "m1")]
        id: String,
    },
    /// Inspect an abandoned slot. Only --discard removes its private data.
    Recover {
        id: String,
        #[arg(long)]
        discard: bool,
        /// Reattach an abandoned, unexpired checkpoint in the foreground.
        #[arg(long, conflicts_with = "discard")]
        resume: bool,
    },
    /// Shut down a session and discard its writable disk.
    Destroy {
        #[arg(default_value = "m1")]
        id: String,
    },
    /// Start, probe, and shut down one to fifty isolated guests sequentially.
    Smoke {
        #[arg(long)]
        cache: PathBuf,
        #[arg(long,default_value_t=1,value_parser=clap::value_parser!(u32).range(1..=50))]
        cycles: u32,
        /// Total budget from jailer launch to verified Hello.
        #[arg(long, default_value_t=15000, value_parser=clap::value_parser!(u64).range(1..=60000))]
        boot_timeout_ms: u64,
    },
}

#[cfg(test)]
#[test]
fn named_and_foreground_arguments() {
    use clap::CommandFactory;
    Cli::command().debug_assert();
    let parse = |args: &[&str]| {
        Cli::try_parse_from(
            ["pageroost", "create", "--cache", "/tmp/test"]
                .into_iter()
                .chain(args.iter().copied()),
        )
    };
    assert!(matches!(parse(&["dev-01"]).unwrap().action,
        Action::Create{name:Some(n), id:None, mode:Mode::Reporting, policy:Control::Off,..} if n=="dev-01"));
    assert!(matches!(parse(&["--id","m3"]).unwrap().action,
        Action::Create{name:None, id:Some(i), ..} if i=="m3"));
    assert!(parse(&["dev-01", "--id", "m1"]).is_err());
    assert!(parse(&["--workspace", "./src"]).is_err());
    assert!(parse(&["dev-01", "--workspace", "./src"]).is_ok());
    for runtime in RUNTIMES {
        assert!(parse(&["dev", "--runtime", runtime, "--workspace", "."]).is_ok());
    }
    assert!(parse(&["dev", "--runtime", "../cpp"]).is_err());
}

#[cfg(test)]
#[test]
fn explicit_runtime_is_verified_in_its_own_cache() {
    let root = std::env::temp_dir().join(format!("pr-runtime-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let cache = root.join("runtimes/python");
    let image = cache.join("image");
    fs::create_dir_all(&image).unwrap();
    let marker = image.join("runtime");
    fs::write(&marker, "python\n").unwrap();
    fs::write(
        image.join("SHA256SUMS"),
        format!("{}  runtime\n", sha(&marker).unwrap()),
    )
    .unwrap();
    assert_eq!(runtime_cache(root.clone(), Some("python")).unwrap(), cache);
    assert!(runtime_cache(root.clone(), Some("cpp")).is_err());
    fs::write(image.join("SHA256SUMS"), "wrong  runtime\n").unwrap();
    assert!(runtime_cache(root.clone(), Some("python")).is_err());
    fs::write(&marker, "shell\n").unwrap();
    assert!(runtime_cache(root.clone(), Some("python")).is_err());
    fs::remove_dir_all(&root).unwrap();
}

fn sha(path: &Path) -> Result<String> {
    let mut digest = Sha256::new();
    io::copy(
        &mut File::open(path).with_context(|| path.display().to_string())?,
        &mut digest,
    )?;
    Ok(format!("{:x}", digest.finalize()))
}

fn pin(path: &Path, digest: &str) -> Result<()> {
    ensure!(sha(path)? == digest, "digest mismatch: {}", path.display());
    Ok(())
}

fn copy_file(src: &Path, dst: &Path, mode: u32) -> Result<()> {
    // Never import file modes, capabilities or symlinks from the build tree.
    let input = File::options()
        .read(true)
        .open(src)
        .with_context(|| format!("open {}", src.display()))?;
    let metadata = input.metadata()?;
    let limit = if dst.ends_with("rootfs.ext4") {
        448 * 1024 * 1024
    } else {
        64 * 1024 * 1024
    };
    ensure!(
        metadata.is_file() && metadata.len() <= limit,
        "invalid input {}",
        src.display()
    );
    let mut output = File::create_new(dst)?;
    io::copy(&mut input.take(limit), &mut output)?;
    output.set_permissions(Permissions::from_mode(mode))?;
    Ok(())
}

struct Jail {
    slot: Slot,
    child: Option<Child>,
    owned: bool,
    lease: File,
}
impl Jail {
    fn reserve(slot: Slot) -> Result<Self> {
        recovery::reserve_space()?;
        DirBuilder::new().mode(0o700).create(slot.base).context(
            "session already exists or jail parent unavailable; inspect before retrying",
        )?;
        let lease = File::open(slot.base)?;
        lease.lock().context("reserve session lease")?;
        let jail = Self {
            slot,
            child: None,
            owned: true,
            lease,
        };
        recovery::record(slot, &jail.lease, false, None)?;
        Ok(jail)
    }
    fn prepare(&self, cache: &Path, imported: Option<&Path>) -> Result<String> {
        let base = Path::new(self.slot.base);
        let root = Path::new(self.slot.root);
        let image = cache.join("image");
        fs::create_dir_all(root)?;
        fs::create_dir(base.join("bin"))?;
        for (name, digest) in [("firecracker", FC), ("jailer", JAILER)] {
            let dst = base.join("bin").join(name);
            copy_file(&cache.join("bin").join(name), &dst, 0o755)?;
            pin(&dst, digest)?;
        }
        let sums = fs::read_to_string(image.join("SHA256SUMS"))
            .context("missing guest manifest, run bash guest/build.sh")?;
        image_revision(&image, &sums)?;
        for name in ["vmlinux", "rootfs.ext4", "work.ext4", "image-id"] {
            let expected = sums
                .lines()
                .filter_map(|l| l.split_once("  "))
                .find(|(_, file)| *file == name)
                .context("incomplete guest manifest")?
                .0;
            let dst = root.join(name);
            if name == "work.ext4"
                && let Some(disk) = imported
            {
                copy_file(disk, &dst, 0o600)?;
                ensure!(
                    dst.metadata()?.len() == 64 * 1024 * 1024,
                    "invalid workspace disk"
                );
                File::create_new(base.join("workspace"))?;
            } else {
                copy_file(&image.join(name), &dst, 0o444)?;
                pin(&dst, expected)?;
            }
        }
        let work = root.join("work.ext4");
        chown(&work, Some(self.slot.uid), Some(self.slot.uid))?;
        fs::set_permissions(&work, Permissions::from_mode(0o600))?;
        let identity = fs::read_to_string(root.join("image-id"))?.trim().to_owned();
        ensure!(
            identity.len() == 64 && identity.bytes().all(|c| c.is_ascii_hexdigit()),
            "invalid guest identity"
        );
        Ok(identity)
    }
    fn start(&mut self) -> Result<()> {
        let base = Path::new(self.slot.base);
        let log = File::options()
            .create(true)
            .append(true)
            .open(base.join("console.log"))?;
        let mut cmd = Command::new(base.join("bin/jailer"));
        cmd.env_clear()
            .current_dir(base)
            .args(["--id", self.slot.name, "--exec-file"])
            .arg(base.join("bin/firecracker"))
            .args([
                "--uid",
                &self.slot.uid.to_string(),
                "--gid",
                &self.slot.uid.to_string(),
                "--chroot-base-dir",
                self.slot.base,
                "--",
                "--api-sock",
                "/api.sock",
                "--level",
                "Warning",
            ])
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);
        if prefault_enabled() {
            cmd.arg("--pageroost-prefault");
        }
        recovery::record(self.slot, &self.lease, true, None)?;
        let parent = std::process::id();
        // SAFETY: prctl is a direct Linux syscall, with no allocation in the child.
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::getppid() as u32 != parent {
                    return Err(io::Error::from_raw_os_error(libc::ECHILD));
                }
                Ok(())
            });
        }
        let child = cmd.spawn().context("start verified Firecracker jailer")?;
        let pid = child.id();
        self.child = Some(child);
        recovery::record(self.slot, &self.lease, false, Some(pid))
    }
    fn check(&mut self) -> Result<()> {
        if let Some(status) = self.child.as_mut().context("missing VMM")?.try_wait()? {
            bail!("VMM exited before shutdown: {status}")
        }
        ensure!(!STOP.load(Ordering::Relaxed), "interrupted");
        Ok(())
    }
    fn wait(&mut self) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(4);
        let child = self.child.as_mut().context("missing VMM")?;
        loop {
            if let Some(status) = child.try_wait()? {
                ensure!(status.success(), "VMM shutdown failed: {status}");
                return Ok(());
            }
            ensure!(Instant::now() < deadline, "guest shutdown timed out");
            thread::sleep(Duration::from_millis(10));
        }
    }
    fn reap(&mut self) -> Result<()> {
        if let Some(child) = self.child.as_mut() {
            if child.try_wait()?.is_none() {
                child.kill()?;
            }
            child.wait()?;
            self.child = None;
        }
        Ok(())
    }
    fn cleanup(&mut self) -> Result<()> {
        self.reap()?;
        let base = Path::new(self.slot.base);
        if base.join("checkpoint.json").try_exists()? && !base.join("stopping").try_exists()? {
            return Ok(());
        }
        if self.owned {
            recovery::remove(self.slot, &self.lease).context("remove owned session")?;
            self.owned = false;
        }
        Ok(())
    }
}
impl Drop for Jail {
    fn drop(&mut self) {
        let _ = self.cleanup();
    }
}

enum Lifecycle {
    Smoke,
    Foreground,
    Managed(String, Option<PathBuf>),
}

fn boot(
    jail: &mut Jail,
    cache: &Path,
    lifecycle: Lifecycle,
    timeout: Duration,
    profile: &str,
    mode: Mode,
    config: Config,
) -> Result<String> {
    let policy = config.policy;
    let slot = jail.slot;
    let root = Path::new(slot.root);
    let imported = if let Lifecycle::Managed(name, disk) = &lifecycle {
        fs::write(Path::new(slot.base).join("name"), name)?;
        disk.as_deref()
    } else {
        None
    };
    let expected = jail.prepare(cache, imported)?;
    let start = Instant::now();
    jail.start()?;
    let deadline = start + timeout;
    while let Err(error) = ready(root) {
        jail.check()?;
        ensure!(Instant::now() < deadline, "guest boot timeout");
        ensure!(
            start.elapsed() < Duration::from_secs(3),
            "API socket timeout: {error:#}"
        );
        thread::sleep(Duration::from_millis(2));
    }
    let api_ms = start.elapsed().as_secs_f64() * 1000.;
    ensure!(Instant::now() < deadline, "guest boot timeout");
    let track = matches!(lifecycle, Lifecycle::Managed(..)) && api::track()?;
    ensure!(
        !track || policy == Control::Off,
        "snapshots require an unmanaged balloon"
    );
    configure(root, slot.cid, mode, track)?;
    let hello = loop {
        jail.check()?;
        match request(root, Op::Hello) {
            Ok(reply) => break reply,
            Err(e) if Instant::now() >= deadline => return Err(e).context("guest hello deadline"),
            Err(_) => thread::sleep(Duration::from_millis(10)),
        }
    };
    let ready_ms = start.elapsed().as_secs_f64() * 1000.;
    ensure!(Instant::now() <= deadline, "guest boot timeout");
    verify(&hello, &expected, profile, mode == Mode::Reporting)?;
    let health = request(root, Op::Probe)?;
    verify(&health, &expected, profile, mode == Mode::Reporting)?;
    fs::write(
        Path::new(slot.base).join("identity"),
        serde_json::to_vec(&health)?,
    )?;
    ensure!(
        hello.boot_id == health.boot_id,
        "guest changed during handshake"
    );
    let pid = jail.child.as_ref().unwrap().id();
    ensure!(
        fs::metadata(format!("/proc/{pid}"))?.uid() == slot.uid,
        "VMM privilege drop failed"
    );
    let placement = (config.spread_vcpus || config.adaptive_cpu)
        .then(|| {
            crate::placement::spread(
                pid,
                (slot.cid - FIRST.cid) as usize,
                config.allow_siblings || config.adaptive_cpu,
            )
        })
        .transpose()?;
    let mut actor = if policy != Control::Off {
        Some(Actor::open(
            Path::new(slot.base),
            root,
            &health,
            config,
            mode != Mode::Stock,
        )?)
    } else {
        None
    };
    if config.adaptive_cpu {
        actor.as_mut().context("missing CPU supervisor")?.cpu =
            Some(crate::placement::Adaptive::new(
                pid,
                placement.as_ref().context("missing initial placement")?,
                config.isolate_cold_start,
                config.contention_aware,
            )?);
    }
    println!(
        "{}",
        json!({"id":slot.name,"policy":format!("{policy:?}"),
            "build_admission": config.limit_builds.then(||crate::controller::admission::settings(config.adaptive_admission)),
            "adaptive_cpu": config.adaptive_cpu,
            "isolate_cold_start": config.isolate_cold_start,
            "contention_aware": config.contention_aware,
            "persistent_vsock": config.persistent,
            "placement": placement,
            "adaptive":matches!(policy,Control::Adaptive|Control::Pulse).then(||json!({"max_balloon_mib":config.limits.cap_mib(),"idle_ms":config.limits.idle_ms()})),
            "cid":slot.cid,"mode":format!("{mode:?}"),"port":pr_protocol::PORT,"api_ms":api_ms,"ready_ms":ready_ms,"vmm_pid":pid,"vmm_uid":slot.uid,"guest":health})
    );
    io::stdout().flush()?;
    let mut lease = None;
    if let Lifecycle::Managed(name, _) = &lifecycle {
        lease = api::install(slot, name, &health.boot_id)?;
        sessions::notify_ready()?;
    }
    if let Some(timer) = lease.take() {
        return api::supervise(jail, timer, hello.boot_id);
    }
    if !matches!(lifecycle, Lifecycle::Smoke) {
        while !Path::new(slot.base).join("stopping").exists() && !STOP.load(Ordering::Relaxed) {
            jail.check()?;
            if let Some(actor) = actor.as_mut() {
                if let Err(error) = actor.step() {
                    actor.quarantine(&error);
                    return Err(error).context("controller quarantined session");
                }
            } else {
                thread::sleep(Duration::from_millis(25));
            }
        }
    }
    let bye = match actor.as_mut() {
        Some(actor) => actor.shutdown()?,
        None => request(root, Op::Shutdown)?,
    };
    ensure!(bye.boot_id == hello.boot_id, "shutdown identity mismatch");
    jail.wait()?;
    Ok(hello.boot_id)
}
fn session(
    cache: &Path,
    lifecycle: Lifecycle,
    timeout: Duration,
    slot: Slot,
    profile: &str,
    mode: Mode,
    config: Config,
) -> Result<String> {
    let mut jail = Jail::reserve(slot)?;
    let result = boot(&mut jail, cache, lifecycle, timeout, profile, mode, config);
    if result.is_err()
        && let Ok(log) = fs::read_to_string(Path::new(slot.base).join("console.log"))
    {
        eprintln!(
            "{}",
            log.lines()
                .rev()
                .take(50)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
    jail.cleanup()?;
    result
}
fn probe_slot(slot: Slot) -> Result<Reply> {
    let root = Path::new(slot.root);
    let previous: Reply =
        serde_json::from_slice(&fs::read(Path::new(slot.base).join("identity"))?)?;
    let reply = crate::transport::inspect_probe(root)?;
    verify(
        &reply,
        &previous.image,
        &previous.profile,
        previous.reporting,
    )?;
    ensure!(reply.boot_id == previous.boot_id, "stale guest");
    Ok(reply)
}
fn dispatch(id: &str, action: Work) -> Result<pr_protocol::Outcome> {
    let (slot, reply) = sessions::inspect(id)?;
    let root = Path::new(slot.root);
    let generation = reply.boot_id;
    let action = match action {
        Work::Exec {
            id: 0,
            tool,
            value,
            timeout_ms,
        } => {
            let status = job(root, &generation, Work::Status)?;
            Work::Exec {
                id: status
                    .latest
                    .checked_add(1)
                    .context("request ID exhausted")?,
                tool,
                value,
                timeout_ms,
            }
        }
        other => other,
    };
    let base = Path::new(slot.base);
    let result = if base.join("control.sock").try_exists()?
        && !matches!(action, Work::Status | Work::Cancel { .. })
    {
        submit(base, &generation, action)?
    } else {
        job(root, &generation, action)?
    };
    Ok(result)
}

fn command(id: &str, action: Work) -> Result<()> {
    let result = dispatch(id, action)?;
    println!("{}", serde_json::to_string(&result)?);
    check_outcome(&result)
}

fn run_tool(id: &str, tool: Tool, value: u32, timeout_ms: u32) -> Result<()> {
    let result = dispatch(
        id,
        Work::Exec {
            id: 0,
            tool,
            value,
            timeout_ms,
        },
    )?;
    print!("{}", result.stdout);
    eprint!("{}", result.stderr);
    if result.truncated {
        eprintln!("Guest output truncated at 4096 bytes per stream");
    }
    check_outcome(&result)?;
    if tool == Tool::Test && result.stdout.is_empty() {
        println!("PASS {id}");
    }
    if tool == Tool::Build {
        println!(
            "Built {id} in {:.1} ms (guest time)",
            result.elapsed_us as f64 / 1000.0
        );
    }
    Ok(())
}

fn check_outcome(result: &pr_protocol::Outcome) -> Result<()> {
    match (result.state.as_str(), result.exit, result.signal) {
        ("ok", _, _) | ("exited", Some(0), _) => Ok(()),
        ("exited", Some(code), _) => bail!("guest command failed with exit code {code}"),
        ("exited", _, Some(signal)) => bail!("guest command stopped by signal {signal}"),
        (state, _, _) => bail!("guest command failed ({state})"),
    }
}
pub fn run() -> Result<()> {
    let cli = Cli::parse();
    if let Action::Files(command) = cli.action {
        return files::run(command);
    }
    // SAFETY: ID queries have no preconditions. Signal handler only stores an atomic flag.
    unsafe {
        ensure!(
            libc::geteuid() == 0,
            "run the host CLI with sudo or use ./pageroost"
        );
        libc::signal(libc::SIGINT, stop as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, stop as *const () as libc::sighandler_t);
    }
    match cli.action {
        Action::Files(_) => unreachable!(),
        Action::WorkspaceBridge { name } => files::bridge(&name)?,
        Action::Serve {
            workspace_root,
            cache,
        } => api::serve(&workspace_root, &cache)?,
        Action::Doctor {
            cache,
            runtime,
            json,
        } => doctor::run(&runtime_cache(cache, runtime.as_deref())?, json)?,
        Action::List { json } => sessions::list(json)?,
        Action::Stats { id, json } => sessions::stats(&id, json)?,
        Action::Edit { id, value } => run_tool(&id, Tool::Edit, value, 10_000)?,
        Action::Build { id, timeout_ms } => run_tool(&id, Tool::Build, 0, timeout_ms)?,
        Action::Test {
            id,
            value,
            timeout_ms,
        } => {
            let imported = sessions::imported(&id)?;
            ensure!(
                value.is_some() || imported,
                "the bundled example needs an expected value"
            );
            ensure!(
                value.is_none() || !imported,
                "use test {id} without a value for an imported workspace"
            );
            run_tool(&id, Tool::Test, value.unwrap_or_default(), timeout_ms)?;
        }
        Action::Exec {
            id,
            tool,
            value,
            request_id,
            timeout_ms,
        } => {
            let tool: Tool = serde_json::from_value(json!(tool))?;
            ensure!(request_id != Some(0), "request IDs start at 1");
            command(
                &id,
                Work::Exec {
                    id: request_id.unwrap_or(0),
                    tool,
                    value,
                    timeout_ms,
                },
            )?;
        }
        Action::Cancel { id, request_id } => command(&id, Work::Cancel { id: request_id })?,
        Action::WaitBegin { id, epoch } => command(&id, Work::WaitBegin { epoch })?,
        Action::WaitEnd { id, epoch } => command(&id, Work::WaitEnd { epoch })?,
        Action::Status { id } => command(&id, Work::Status)?,
        Action::Create {
            name,
            runtime,
            workspace,
            cache,
            profile,
            id,
            mode,
            policy,
            persistent_vsock,
            spread_vcpus,
            allow_siblings,
            limit_builds,
            adaptive_admission,
            adaptive_cpu,
            isolate_cold_start,
            contention_aware,
            max_balloon_mib,
            idle_ms,
        } => {
            if matches!(runtime.as_deref(), Some("python" | "shell")) {
                ensure!(workspace.is_some(), "this runtime requires --workspace DIR");
            }
            let cache = runtime_cache(cache, runtime.as_deref())?;
            let image = cache.join("image");
            image_revision(&image, &fs::read_to_string(image.join("SHA256SUMS"))?)?;
            let profile =
                profile.unwrap_or_else(|| if name.is_some() { CODING } else { PROFILE }.into());
            ensure!(
                policy == Control::Off
                    || (profile == CODING
                        && (mode == Mode::Reporting || policy == Control::Observe)),
                "policy needs a coding guest with reporting"
            );
            ensure!(profile == PROFILE || profile == CODING, "unknown profile");
            ensure!(
                !persistent_vsock || policy != Control::Off,
                "persistent vsock needs a supervisor policy"
            );
            let mut config = Config::new(policy, max_balloon_mib, idle_ms)?;
            config.persistent = persistent_vsock;
            config.spread_vcpus = spread_vcpus;
            config.allow_siblings = allow_siblings;
            ensure!(
                !limit_builds || policy != Control::Off,
                "build admission needs a supervisor policy"
            );
            config.limit_builds = limit_builds;
            config.adaptive_admission = adaptive_admission;
            ensure!(
                !adaptive_cpu || policy != Control::Off,
                "adaptive CPU placement needs a supervisor policy"
            );
            config.adaptive_cpu = adaptive_cpu;
            config.isolate_cold_start = isolate_cold_start;
            config.contention_aware = contention_aware;
            let (slot, lifecycle) = match name {
                Some(name) => {
                    sessions::validate(&name)?;
                    ensure!(
                        profile == CODING,
                        "named sessions require the coding profile"
                    );
                    match std::env::var("PAGEROOST_MANAGED_SLOT") {
                        Ok(id) => {
                            let disk = workspace
                                .map(|_| {
                                    std::env::var_os("PAGEROOST_WORK_DISK")
                                        .map(PathBuf::from)
                                        .context("workspace disk missing")
                                })
                                .transpose()?;
                            (slot(&id)?, Lifecycle::Managed(name, disk))
                        }
                        Err(_) => return sessions::start(&name, &cache, workspace.as_deref()),
                    }
                }
                None => (slot(id.as_deref().unwrap_or("m1"))?, Lifecycle::Foreground),
            };
            sessions::check_uid(slot)?;
            session(
                &cache,
                lifecycle,
                Duration::from_secs(15),
                slot,
                &profile,
                mode,
                config,
            )?;
        }
        Action::Inspect { id } => println!(
            "{}",
            serde_json::to_string_pretty(&sessions::inspect(&id)?.1)?
        ),
        Action::Recover {
            id,
            discard,
            resume,
        } => {
            if resume {
                recovery::resume(&id)?;
            } else {
                recovery::recover(&id, discard)?;
            }
        }
        Action::Destroy { id } => {
            sessions::destroy(&id)?;
        }
        Action::Smoke {
            cache,
            cycles,
            boot_timeout_ms,
        } => {
            let slot = FIRST;
            sessions::check_uid(slot)?;
            let mut seen = std::collections::HashSet::new();
            for _ in 0..cycles {
                let boot_id = session(
                    &cache,
                    Lifecycle::Smoke,
                    Duration::from_millis(boot_timeout_ms),
                    slot,
                    PROFILE,
                    Mode::Reporting,
                    Config::new(Control::Off, None, None)?,
                )?;
                ensure!(seen.insert(boot_id), "duplicate guest boot ID");
                ensure!(!Path::new(slot.base).exists(), "residual M1 jail");
            }
            eprintln!("Passed {cycles} boot/probe/shutdown cycle(s)");
        }
    }
    Ok(())
}
