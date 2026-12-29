mod cgroup;
mod smoke;
use crate::{
    config::{Config, MIB, VMM},
    doctor::Check,
};
use anyhow::{Context, Result, ensure};
pub use smoke::{allocate, smoke};
use std::{
    ffi::CString,
    fs::{self, File},
    mem::MaybeUninit,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::ffi::OsStrExt,
    },
    path::Path,
    process::Command,
};

fn kib(text: &str, key: &str) -> Result<u64> {
    let line = text
        .lines()
        .find(|l| l.split_once(':').is_some_and(|(k, _)| k == key))
        .with_context(|| format!("missing {key}"))?;
    let mut fields = line.split_ascii_whitespace().skip(1);
    let n = fields.next().context("missing size")?.parse::<u64>()?;
    ensure!(fields.next() == Some("kB"), "expected kB for {key}");
    n.checked_mul(1024).context("size overflow")
}
fn memory() -> Result<(u64, u64)> {
    let raw = fs::read_to_string("/proc/meminfo")?;
    Ok((kib(&raw, "MemTotal")?, kib(&raw, "MemAvailable")?))
}
fn psi_total(s: &str) -> Result<u64> {
    s.lines()
        .find(|l| l.starts_with("full "))
        .and_then(|l| {
            l.split_ascii_whitespace()
                .find_map(|s| s.strip_prefix("total="))
        })
        .context("missing PSI full total")?
        .parse()
        .context("PSI total")
}
fn pressure() -> Result<u64> {
    psi_total(&fs::read_to_string("/proc/pressure/memory")?)
}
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
fn disk(path: &Path, minimum: u32) -> Result<String> {
    let path = fs::canonicalize(path)?;
    let raw = CString::new(path.as_os_str().as_bytes())?;
    let mut buf = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: raw is NUL terminated, and statvfs initializes buf on success.
    if unsafe { libc::statvfs(raw.as_ptr(), buf.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let stat = unsafe { buf.assume_init() };
    let free = (stat.f_bavail as u128) * (stat.f_frsize as u128) / u128::from(MIB);
    ensure!(
        free >= u128::from(minimum),
        "only {free} MiB free, require {minimum} MiB"
    );
    Ok(format!("{} has {free} MiB available", path.display()))
}
fn version(text: &str) -> Result<String> {
    let found = text
        .lines()
        .next()
        .unwrap_or_default()
        .split_ascii_whitespace()
        .find(|s| {
            s.trim_start_matches('v')
                .starts_with(|c: char| c.is_ascii_digit())
        })
        .context("no version in first line")?;
    ensure!(
        found.trim_start_matches('v') == VMM.trim_start_matches('v'),
        "found {found}, require {VMM}"
    );
    Ok(found.into())
}
fn binary(name: &str) -> Result<String> {
    let out = Command::new(name)
        .arg("--version")
        .output()
        .with_context(|| format!("run {name} --version (check PATH)"))?;
    ensure!(out.status.success(), "{name} --version failed");
    version(&String::from_utf8(out.stdout)?)
}
pub fn preflight(checks: &mut Vec<Check>, cfg: &Config, storage: &Path) {
    let mut check = |name, result: Result<String>| {
        checks.push(Check {
            name,
            ok: result.is_ok(),
            detail: result.unwrap_or_else(|e| format!("{e:#}")),
        })
    };
    check("kvm", kvm());
    check(
        "memory",
        memory().and_then(|(total, available)| {
            let total = total / MIB;
            let required =
                u64::from(cfg.host.fleet_max_mib) + u64::from(cfg.host.min_host_available_mib);
            ensure!(
                total >= required,
                "{total} MiB total, need fleet + reserve of {required} MiB"
            );
            ensure!(
                available / MIB >= required,
                "only {} MiB available, need {required} MiB",
                available / MIB
            );
            Ok(format!(
                "{total} MiB total, {} MiB available",
                available / MIB
            ))
        }),
    );
    check("storage", disk(storage, cfg.host.min_disk_free_mib));
    check(
        "memory PSI",
        pressure().map(|t| format!("full total {t} us")),
    );
    check(
        "process accounting",
        fs::read_to_string("/proc/self/smaps_rollup")
            .context("read smaps_rollup")
            .and_then(|s| kib(&s, "Pss"))
            .map(|n| format!("self PSS {n} bytes")),
    );
    check("cgroup v2 controllers", cgroup::controllers());
    check(
        "cgroup isolation",
        cgroup::probe(u64::from(cfg.host.fleet_max_mib) * MIB),
    );
    check("firecracker", binary("firecracker"));
    check("jailer", binary("jailer"));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn proc_fields() {
        assert_eq!(kib("Pss_Anon: 55 kB\nPss: 2 kB", "Pss").unwrap(), 2048);
        assert!(kib("Pss: 2 MB", "Pss").is_err());
        assert_eq!(
            psi_total("some total=99\nfull avg10=0.00 total=23").unwrap(),
            23
        );
        assert!(psi_total("some total=99").is_err());
    }
    #[test]
    fn exact_release() {
        assert!(version("Firecracker v1.19.0\nSupported snapshot versions:").is_ok());
        assert!(version("Jailer v1.19.01").is_err());
        assert!(version("v1.19.0-rc.1").is_err());
    }
}
