use std::{env, fs, path::Path, process::Command};

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn revision() -> Option<String> {
    if let Ok(data) = fs::read(".cargo_vcs_info.json") {
        println!("cargo:rerun-if-changed=.cargo_vcs_info.json");
        let info: serde_json::Value = serde_json::from_slice(&data).ok()?;
        return Some(info["git"]["sha1"].as_str()?.to_owned());
    }
    let root = Path::new("../..");
    if root.join(".git").exists() && root.join("REVISION").is_file() {
        // Resolve paths through Git for linked worktrees and detached HEADs.
        for name in [
            Some("HEAD".to_owned()),
            git(&["symbolic-ref", "-q", "HEAD"]),
        ]
        .into_iter()
        .flatten()
        {
            let path = git(&["rev-parse", "--git-path", &name])?;
            println!("cargo:rerun-if-changed={path}");
        }
        return git(&["rev-parse", "--verify", "HEAD"]);
    }
    if root.join("REVISION").is_file() {
        println!("cargo:rerun-if-changed=../../REVISION");
        return Some(
            fs::read_to_string(root.join("REVISION"))
                .ok()?
                .trim()
                .to_owned(),
        );
    }
    env::var("PAGEROOST_NIX_REVISION").ok()
}

fn main() {
    println!("cargo:rerun-if-env-changed=PAGEROOST_NIX_REVISION");
    println!("cargo:rerun-if-changed=build.rs");
    let sha = revision()
        .filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .unwrap_or_else(|| "unknown".into());
    let version = env!("CARGO_PKG_VERSION");
    println!("cargo:rustc-env=PAGEROOST_REVISION={sha}");
    println!("cargo:rustc-env=PAGEROOST_VERSION={version} ({sha})");
}
