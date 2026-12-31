use super::{FC, JAILER, SLOTS, pin, sessions};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{
    fs::{self, File},
    os::fd::{AsRawFd, FromRawFd},
    path::Path,
};

fn kvm() -> Result<String> {
    let dev = File::options()
        .read(true)
        .write(true)
        .open("/dev/kvm")
        .context("open /dev/kvm read-write (check KVM and group access)")?;
    // Linux KVM_GET_API_VERSION and KVM_CREATE_VM take zero-valued arguments.
    // SAFETY: dev is open for both calls. Neither request dereferences a pointer.
    let version = unsafe { libc::ioctl(dev.as_raw_fd(), 0xae00, 0) };
    ensure!(version == 12, "KVM API version {version}, expected 12");
    let fd = unsafe { libc::ioctl(dev.as_raw_fd(), 0xae01, 0) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error()).context("KVM_CREATE_VM");
    }
    // SAFETY: successful KVM_CREATE_VM returns a new owned fd. No guest is booted.
    drop(unsafe { File::from_raw_fd(fd) });
    Ok("KVM API 12, created and closed an empty VM".into())
}
fn image(cache: &Path) -> Result<String> {
    pin(&cache.join("bin/firecracker"), FC)?;
    pin(&cache.join("bin/jailer"), JAILER)?;
    let dir = cache.join("image");
    let sums = fs::read_to_string(dir.join("SHA256SUMS"))?;
    for name in [
        "vmlinux",
        "kernel.config",
        "rootfs.ext4",
        "work.ext4",
        "image-id",
    ] {
        let digest = sums
            .lines()
            .filter_map(|l| l.split_once("  "))
            .find(|(_, file)| *file == name)
            .context("incomplete image manifest")?
            .0;
        pin(&dir.join(name), digest)?;
    }
    ensure!(dir.join("bundle.sha256").is_file(), "missing coding bundle");
    let revision = super::image_revision(&dir, &sums)?;
    Ok(format!(
        "verified guest {revision} and VMM in {}",
        cache.display()
    ))
}

pub(super) fn run(cache: &Path, json_output: bool) -> Result<()> {
    if !json_output {
        println!("pageroost {}", env!("PAGEROOST_VERSION"));
    }
    let mut checks = Vec::new();
    let mut ok = true;
    let mut check = |name: &str, result: Result<String>| {
        let passed = result.is_ok();
        ok &= passed;
        let detail = result.unwrap_or_else(|e| format!("{e:#}"));
        if !json_output {
            println!("{:4} {name}: {detail}", if passed { "OK" } else { "FAIL" });
        }
        checks.push(json!({"check":name,"ok":passed,"detail":detail}));
    };
    check(
        "KVM",
        kvm().context("enable hardware or nested virtualization"),
    );
    check(
        "systemd",
        (|| {
            ensure!(
                Path::new("/run/systemd/system").is_dir()
                    && Path::new("/usr/bin/systemd-run").is_file(),
                "enable systemd for named sessions or use foreground mode"
            );
            let help = std::process::Command::new("/usr/bin/systemd-run")
                .arg("--help")
                .output()?;
            ensure!(
                help.status.success()
                    && String::from_utf8_lossy(&help.stdout).contains("--expand-environment"),
                "systemd-run must support --expand-environment"
            );
            Ok("background services supported".into())
        })(),
    );
    check(
        "slots",
        (|| {
            ensure!(Path::new("/srv").is_dir(), "missing /srv for jails");
            let mut free = 0;
            for s in SLOTS {
                if !Path::new(s.base).try_exists()? && sessions::check_uid(s).is_ok() {
                    free += 1;
                }
            }
            ensure!(free > 0, "all slots occupied or reserved IDs unavailable");
            Ok(format!("{free} of {} available", SLOTS.len()))
        })(),
    );
    check(
        "image",
        image(cache).context("run ./pageroost init as a normal user"),
    );
    if json_output {
        println!(
            "{}",
            json!({"ok":ok,"checks":checks,"version":env!("CARGO_PKG_VERSION"),"revision":env!("PAGEROOST_REVISION")})
        );
    }
    ensure!(ok, "preflight failed");
    Ok(())
}
