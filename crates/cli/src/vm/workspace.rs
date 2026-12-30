//! Snapshot before service launch so source errors reach the calling terminal.
//! Hand off an unlinked disk by descriptor, never a caller-selected mount.
use super::sha;
use anyhow::{Context, Result, ensure};
use std::{
    env,
    fs::{self, File},
    os::{
        fd::AsRawFd,
        unix::{fs::OpenOptionsExt, process::CommandExt},
    },
    path::Path,
    process::{Command, Stdio},
};

pub(super) fn snapshot(cache: &Path, source: &Path) -> Result<File> {
    let image = cache.join("image");
    let marker = fs::read_to_string(image.join("workspace-v1"))
        .context("workspace support missing. Rebuild with ./pageroost init")?;
    ensure!(
        marker.trim() == format!("{}  SHA256SUMS", sha(&image.join("SHA256SUMS"))?),
        "workspace image changed. Run ./pageroost init"
    );
    // A direct root invocation without sudo gets only public read access.
    let account = |key: &str| -> Result<u32> {
        let id = env::var(key).unwrap_or_else(|_| "65534".into()).parse()?;
        ensure!(
            id != 0 && id != u32::MAX,
            "run ./pageroost create from a normal account"
        );
        Ok(id)
    };
    let file = File::options()
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_TMPFILE)
        .open("/srv")
        .context("create temporary work disk in /srv")?;
    let runtime = match fs::read_to_string(image.join("runtime")) {
        Ok(value) => value,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "c".into(),
        Err(e) => return Err(e.into()),
    };
    ensure!(
        super::RUNTIMES.contains(&runtime.trim()),
        "unknown guest runtime"
    );
    let status = Command::new("/usr/bin/python3")
        .env_clear()
        .env("PATH", "/usr/bin:/usr/sbin")
        .args(["-I", "-c", include_str!("workspace.py")])
        .arg(source)
        .arg(runtime.trim())
        .uid(account("SUDO_UID")?)
        .gid(account("SUDO_GID")?)
        .stdin(Stdio::null())
        .stdout(file.try_clone()?)
        .status()
        .context("start workspace importer")?;
    ensure!(status.success(), "workspace importer failed ({status})");
    file.sync_data()
        .context("flush imported work disk to /srv")?;
    ensure!(
        file.metadata()?.len() == 64 * 1024 * 1024,
        "incomplete workspace disk"
    );
    Ok(file)
}

pub(super) fn handoff(file: &File) -> String {
    format!(
        "--setenv=PAGEROOST_WORK_DISK=/proc/{}/fd/{}",
        std::process::id(),
        file.as_raw_fd()
    )
}
