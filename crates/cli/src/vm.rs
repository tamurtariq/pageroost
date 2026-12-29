use crate::transport::{configure, ready, request, verify};
use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand};
use pr_protocol::{Op, PROFILE, Reply};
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

// One exclusive session. Only this foreground owner can clean up the jail.
const BASE: &str = "/srv/pageroost-m1";
const ROOT: &str = "/srv/pageroost-m1/firecracker/m1/root";
const FC: &str = "2f356bb4eeb6b2a2d7985825f68d88025a15d61b3018143c641c692de9da7c7a";
const JAILER: &str = "774afbfb220a3eceadaf33175076ae7cfcfb00ddef9d862091b0f56ab1eb51d6";
const CID: u32 = 52;
const UID: u32 = 61123;
static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn stop(_: i32) {
    STOP.store(true, Ordering::Relaxed);
}

#[derive(Parser)]
#[command(
    version,
    about = "PageRoost single guest supervisor (Linux, trusted M1 images only)"
)]
struct Cli {
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Start the VM and supervise it in the foreground until destroy or Ctrl-C.
    Create {
        #[arg(long,default_value=PROFILE)]
        profile: String,
        #[arg(long)]
        cache: PathBuf,
    },
    /// Query the running guest through vsock.
    Inspect {
        #[arg(default_value = "m1")]
        id: String,
    },
    /// Ask PID 1 to stop. The foreground supervisor owns cleanup.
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
    ensure!(
        metadata.is_file() && metadata.len() <= 64 * 1024 * 1024,
        "invalid input {}",
        src.display()
    );
    let mut output = File::create_new(dst)?;
    io::copy(&mut input.take(64 * 1024 * 1024), &mut output)?;
    output.set_permissions(Permissions::from_mode(mode))?;
    Ok(())
}

struct Jail {
    child: Option<Child>,
    owned: bool,
}
impl Jail {
    fn reserve() -> Result<Self> {
        DirBuilder::new().mode(0o700).create(BASE).context(
            "session m1 already exists or jail parent unavailable; inspect before retrying",
        )?;
        Ok(Self {
            child: None,
            owned: true,
        })
    }
    fn prepare(&self, cache: &Path) -> Result<String> {
        let base = Path::new(BASE);
        let root = Path::new(ROOT);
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
        for name in ["vmlinux", "rootfs.ext4", "work.ext4", "image-id"] {
            let expected = sums
                .lines()
                .filter_map(|l| l.split_once("  "))
                .find(|(_, file)| *file == name)
                .context("incomplete guest manifest")?
                .0;
            let dst = root.join(name);
            copy_file(&image.join(name), &dst, 0o444)?;
            pin(&dst, expected)?;
        }
        let work = root.join("work.ext4");
        chown(&work, Some(UID), Some(UID))?;
        fs::set_permissions(&work, Permissions::from_mode(0o600))?;
        let identity = fs::read_to_string(root.join("image-id"))?.trim().to_owned();
        ensure!(
            identity.len() == 64 && identity.bytes().all(|c| c.is_ascii_hexdigit()),
            "invalid guest identity"
        );
        Ok(identity)
    }
    fn start(&mut self) -> Result<()> {
        let base = Path::new(BASE);
        let log = File::create_new(base.join("console.log"))?;
        let mut cmd = Command::new(base.join("bin/jailer"));
        cmd.env_clear()
            .current_dir(base)
            .args(["--id", "m1", "--exec-file"])
            .arg(base.join("bin/firecracker"))
            .args([
                "--uid",
                &UID.to_string(),
                "--gid",
                &UID.to_string(),
                "--chroot-base-dir",
                BASE,
                "--",
                "--api-sock",
                "/api.sock",
                "--level",
                "Warning",
            ])
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);
        // SAFETY: prctl is a direct Linux syscall, with no allocation in the child.
        unsafe {
            cmd.pre_exec(|| {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        self.child = Some(cmd.spawn().context("start verified Firecracker jailer")?);
        Ok(())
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
    fn cleanup(&mut self) -> Result<()> {
        if let Some(mut child) = self.child.take() {
            if child.try_wait()?.is_none() {
                child.kill()?;
            }
            child.wait()?;
        }
        if self.owned {
            fs::remove_dir_all(BASE).context("remove owned session")?;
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

fn boot(jail: &mut Jail, cache: &Path, interactive: bool, timeout: Duration) -> Result<String> {
    let root = Path::new(ROOT);
    let expected = jail.prepare(cache)?;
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
    configure(root, CID)?;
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
    verify(&hello, &expected)?;
    let health = request(root, Op::Probe)?;
    verify(&health, &expected)?;
    ensure!(
        hello.boot_id == health.boot_id,
        "guest changed during handshake"
    );
    let pid = jail.child.as_ref().unwrap().id();
    ensure!(
        fs::metadata(format!("/proc/{pid}"))?.uid() == UID,
        "VMM privilege drop failed"
    );
    println!(
        "{}",
        json!({"id":"m1","cid":CID,"port":pr_protocol::PORT,"api_ms":api_ms,"ready_ms":ready_ms,"vmm_pid":pid,"vmm_uid":UID,"guest":health})
    );
    io::stdout().flush()?;
    if interactive {
        while !Path::new(BASE).join("stopping").exists() && !STOP.load(Ordering::Relaxed) {
            jail.check()?;
            thread::sleep(Duration::from_millis(25));
        }
    }
    let bye = request(root, Op::Shutdown)?;
    ensure!(bye.boot_id == hello.boot_id, "shutdown identity mismatch");
    jail.wait()?;
    Ok(hello.boot_id)
}
fn session(cache: &Path, interactive: bool, timeout: Duration) -> Result<String> {
    let mut jail = Jail::reserve()?;
    let result = boot(&mut jail, cache, interactive, timeout);
    if result.is_err()
        && let Ok(log) = fs::read_to_string(Path::new(BASE).join("console.log"))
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
fn inspect(id: &str) -> Result<Reply> {
    ensure!(id == "m1", "unknown session");
    let root = Path::new(ROOT);
    let reply = request(root, Op::Probe)?;
    verify(&reply, fs::read_to_string(root.join("image-id"))?.trim())?;
    Ok(reply)
}
pub fn run() -> Result<()> {
    let cli = Cli::parse();
    // SAFETY: ID queries have no preconditions. Signal handler only stores an atomic flag.
    unsafe {
        ensure!(
            libc::geteuid() == 0,
            "the M1 jailer supervisor requires Linux root"
        );
        libc::signal(libc::SIGINT, stop as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, stop as *const () as libc::sighandler_t);
        ensure!(
            libc::getpwuid(UID).is_null() && libc::getgrgid(UID).is_null(),
            "reserved M1 UID/GID already allocated"
        );
    }
    match cli.action {
        Action::Create { cache, profile } => {
            ensure!(profile == PROFILE, "only {PROFILE} is supported");
            session(&cache, true, Duration::from_secs(15))?;
        }
        Action::Inspect { id } => println!("{}", serde_json::to_string_pretty(&inspect(&id)?)?),
        Action::Destroy { id } => {
            inspect(&id)?;
            File::create_new(Path::new(BASE).join("stopping"))?;
            let start = Instant::now();
            while Path::new(BASE).exists() {
                ensure!(
                    start.elapsed() < Duration::from_secs(7),
                    "supervisor did not finish shutdown"
                );
                thread::sleep(Duration::from_millis(25));
            }
        }
        Action::Smoke {
            cache,
            cycles,
            boot_timeout_ms,
        } => {
            let mut seen = std::collections::HashSet::new();
            for _ in 0..cycles {
                let boot_id = session(&cache, false, Duration::from_millis(boot_timeout_ms))?;
                ensure!(seen.insert(boot_id), "duplicate guest boot ID");
                ensure!(!Path::new(BASE).exists(), "residual M1 jail");
            }
            eprintln!("Passed {cycles} boot/probe/shutdown cycle(s)");
        }
    }
    Ok(())
}
