//! All operations run under STATE, after draining the only tool cgroup.
//! The workload cannot write /work itself or the root-owned baseline.
use pr_protocol::{Change, Workspace};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

const LIMIT: u64 = 16 * 1024 * 1024;
const CHUNK: usize = 20 * 1024;
const ROOT: &str = "/work/import";
const BASE: &str = "/work/baseline";
fn check(ok: bool, msg: &str) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(io::Error::other(msg))
    }
}

fn validate(name: &str) -> io::Result<()> {
    check(
        name.len() <= 1024
            && name.split('/').count() <= 33
            && name.split('/').all(|s| {
                !matches!(s, "" | "." | "..")
                    && !s.chars().any(char::is_control)
                    && !s.contains(['\\', '"'])
                    && !matches!(s.to_ascii_lowercase().as_str(), ".git" | ".svn" | ".hg")
            }),
        "invalid path",
    )
}

fn resolve(root: &Path, name: &str) -> io::Result<PathBuf> {
    validate(name)?;
    let mut dir = root.to_owned();
    let mut parts = name.split('/').peekable();
    while let Some(part) = parts.next() {
        dir.push(part);
        if parts.peek().is_some() {
            check(dir.symlink_metadata()?.is_dir(), "invalid parent")?;
        }
    }
    Ok(dir)
}
fn regular(p: &Path) -> io::Result<Option<File>> {
    let m = match p.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    check(
        m.is_file() && m.nlink() == 1 && m.len() <= LIMIT,
        "unsafe or oversized file",
    )?;
    Ok(Some(
        File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(p)?,
    ))
}
fn digest(mut f: File) -> io::Result<String> {
    let mut h = Sha256::new();
    io::copy(&mut f, &mut h)?;
    Ok(format!("{:x}", h.finalize()))
}
fn names(root: &Path, dir: &Path, files: &mut Vec<String>, budget: &mut usize) -> io::Result<()> {
    for item in fs::read_dir(dir)? {
        check(*budget > 0, "workspace entry limit")?;
        *budget -= 1;
        let item = item?;
        let path = item.path();
        let name = path
            .strip_prefix(root)
            .unwrap()
            .to_str()
            .ok_or_else(|| io::Error::other("invalid UTF-8 path"))?;
        validate(name)?;
        if item.file_type()?.is_dir() {
            names(root, &path, files, budget)?;
        } else {
            check(item.file_type()?.is_file(), "unsupported file type")?;
            files.push(name.to_owned());
        }
    }
    Ok(())
}
fn list(root: &Path, offset: usize) -> io::Result<String> {
    let mut files = Vec::new();
    let mut budget = 2048;
    names(root, root, &mut files, &mut budget)?;
    files.sort();
    let mut rows = Vec::new();
    let mut bytes = 0;
    for name in files.into_iter().skip(offset) {
        if bytes > 16000 {
            break;
        }
        let f = regular(&root.join(&name))?.ok_or_else(|| io::Error::other("missing file"))?;
        let m = f.metadata()?;
        bytes += name.len() + 128;
        rows.push((name, m.len(), m.mode() & 0o111 != 0, digest(f)?));
    }
    Ok(serde_json::to_string(&rows)?)
}
fn read(path: &Path, offset: u64) -> io::Result<String> {
    let mut f = regular(path)?.ok_or_else(|| io::Error::other("missing file"))?;
    check(offset <= f.metadata()?.len(), "invalid offset")?;
    f.seek(SeekFrom::Start(offset))?;
    let mut chunk = Vec::new();
    f.take(CHUNK as u64).read_to_end(&mut chunk)?;
    let mut hex = String::with_capacity(chunk.len() * 2);
    for byte in chunk {
        use std::fmt::Write;
        write!(hex, "{byte:02x}").unwrap();
    }
    Ok(hex)
}

fn edit(path: &Path, expected: &str, change: &Change) -> io::Result<String> {
    let current = regular(path)?;
    let exec = current
        .as_ref()
        .map(|f| f.metadata())
        .transpose()?
        .is_some_and(|m| m.mode() & 0o111 != 0);
    let actual = current.map(digest).transpose()?;
    check(
        actual.as_deref().unwrap_or("missing") == expected,
        "file digest conflict",
    )?;
    match change {
        Change::Delete => {
            check(actual.is_some(), "missing file")?;
            fs::remove_file(path)?;
            Ok("missing".into())
        }
        Change::Write(text) => {
            check(
                text.len() <= 16384 && !text.contains('\0'),
                "expected up to 16 KiB text",
            )?;
            let tmp = Path::new("/work/.pending-edit");
            let mut f = File::options()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(tmp)?;
            let mut write = || -> io::Result<()> {
                f.write_all(text.as_bytes())?;
                std::os::unix::fs::chown(tmp, Some(1000), Some(1000))?;
                f.set_permissions(fs::Permissions::from_mode(if exec { 0o700 } else { 0o600 }))?;
                f.sync_all()?;
                fs::rename(tmp, path)
            };
            if let Err(e) = write() {
                let _ = fs::remove_file(tmp);
                return Err(e);
            }
            Ok(format!("{:x}", Sha256::digest(text.as_bytes())))
        }
    }
}
pub(super) fn apply(req: &Workspace, latest: u64) -> io::Result<String> {
    let root = |b: bool| Path::new(if b { BASE } else { ROOT });
    let verify =
        |expected: Option<u64>| check(expected.is_none_or(|n| n == latest), "workspace changed");
    match req {
        Workspace::List {
            baseline,
            offset,
            latest,
        } => {
            verify(*latest)?;
            list(root(*baseline), *offset)
        }
        Workspace::Read {
            baseline,
            path,
            offset,
            latest,
        } => {
            verify(*latest)?;
            read(&resolve(root(*baseline), path)?, *offset)
        }
        Workspace::Edit {
            path,
            expected,
            change,
            ..
        } => edit(&resolve(root(false), path)?, expected, change),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths_and_links() {
        for bad in [
            "",
            "../a",
            "/a",
            "a//b",
            "a/./b",
            "a\nb",
            "x/.git/config",
            "x\\y",
        ] {
            assert!(validate(bad).is_err());
        }
        let root = std::env::temp_dir().join(format!("pr-guest-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("a"), "hello").unwrap();
        std::os::unix::fs::symlink(".", root.join("dir")).unwrap();
        assert!(resolve(&root, "dir/a").is_err());
        assert!(regular(&root.join("dir")).is_err());
        assert_eq!(read(&root.join("a"), 1).unwrap(), "656c6c6f");
        fs::hard_link(root.join("a"), root.join("alias")).unwrap();
        assert!(regular(&root.join("a")).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
