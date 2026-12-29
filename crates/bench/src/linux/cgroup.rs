use crate::record::{Sample, unique_id};
use anyhow::{Context, Result, ensure};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

fn parent() -> Result<PathBuf> {
    let text = fs::read_to_string("/proc/self/cgroup")?;
    let relative = text
        .lines()
        .find_map(|l| l.strip_prefix("0::/"))
        .context("unified cgroup v2 required")?;
    let path = Path::new("/sys/fs/cgroup").join(relative);
    ensure!(
        path.ends_with("observer")
            && path.starts_with("/sys/fs/cgroup")
            && path
                .components()
                .all(|c| !matches!(c, std::path::Component::ParentDir)),
        "run via systemd-run with Delegate=yes and DelegateSubgroup=observer (see docs/m0.md)"
    );
    let p = path.parent().context("missing delegated parent")?;
    ensure!(
        p != Path::new("/sys/fs/cgroup")
            && fs::read_to_string(p.join("cgroup.procs"))?
                .trim()
                .is_empty(),
        "expected an empty delegated domain"
    );
    Ok(p.to_owned())
}

pub(super) fn controllers() -> Result<String> {
    let available = fs::read_to_string(parent()?.join("cgroup.controllers"))?;
    for name in ["cpu", "memory", "io"] {
        ensure!(
            available.split_whitespace().any(|s| s == name),
            "missing delegated {name} controller (available: {})",
            available.trim()
        );
    }
    Ok(available.trim().into())
}

fn value(path: &Path, name: &str) -> Result<u64> {
    fs::read_to_string(path.join(name))
        .with_context(|| name.to_owned())?
        .trim()
        .parse()
        .with_context(|| name.to_owned())
}
fn field(text: &str, key: &str) -> Result<u64> {
    text.lines()
        .filter_map(|l| l.split_once(' '))
        .find(|(name, _)| *name == key)
        .with_context(|| format!("missing {key}"))?
        .1
        .parse()
        .context("invalid cgroup counter")
}

pub(super) struct Group {
    pub fleet: PathBuf,
    pub leaf: PathBuf,
}
impl Group {
    pub fn new(limit: u64) -> Result<Self> {
        let parent = parent()?;
        let controllers = fs::read_to_string(parent.join("cgroup.controllers"))?;
        let enable = if controllers.split_whitespace().any(|c| c == "io") {
            "+cpu +memory +io"
        } else {
            "+cpu +memory"
        };
        fs::write(parent.join("cgroup.subtree_control"), enable)
            .context("enable delegated CPU and memory controllers")?;
        for ancestor in parent
            .ancestors()
            .take_while(|p| p.starts_with("/sys/fs/cgroup"))
        {
            if ancestor == Path::new("/sys/fs/cgroup") {
                break;
            }
            let max = fs::read_to_string(ancestor.join("memory.max"))?;
            if max.trim() != "max" {
                ensure!(
                    max.trim().parse::<u64>()? >= limit,
                    "{} memory.max is below requested budget",
                    ancestor.display()
                )
            }
        }
        let fleet = parent.join(format!("pageroost-{}", unique_id()?));
        fs::create_dir(&fleet)?;
        let group = Self {
            leaf: fleet.join("helper"),
            fleet,
        };
        for (name, n) in [("memory.max", limit), ("memory.swap.max", 0)] {
            fs::write(group.fleet.join(name), n.to_string())
                .with_context(|| format!("write {name}"))?;
            ensure!(value(&group.fleet, name)? == n, "{name} readback mismatch");
        }
        fs::write(group.fleet.join("cgroup.subtree_control"), enable)?;
        fs::create_dir(&group.leaf)?;
        if enable.contains("+io") {
            fs::read_to_string(group.leaf.join("io.stat"))?;
        }
        fs::read_to_string(group.fleet.join("memory.pressure"))?;
        Ok(group)
    }
    pub fn attach(&self, pid: u32) -> Result<()> {
        let path = self.leaf.join("cgroup.procs");
        fs::write(&path, pid.to_string())?;
        ensure!(
            fs::read_to_string(path)?
                .lines()
                .any(|p| p == pid.to_string()),
            "helper membership not confirmed"
        );
        Ok(())
    }
    pub fn oom(&self) -> Result<u64> {
        field(
            &fs::read_to_string(self.fleet.join("memory.events"))?,
            "oom",
        )
    }
    pub fn sample(&self, slot: u64, t_ns: u64) -> Result<Sample> {
        let fleet_bytes = value(&self.fleet, "memory.current")?;
        let stat = fs::read_to_string(self.fleet.join("memory.stat"))?;
        Ok(Sample {
            slot,
            t_ns,
            fleet_bytes,
            leaf_bytes: value(&self.leaf, "memory.current")?,
            anon_bytes: field(&stat, "anon")?,
            file_bytes: field(&stat, "file")?,
            kernel_bytes: field(&stat, "kernel")?,
            swap_bytes: value(&self.fleet, "memory.swap.current")?,
            oom: self.oom()?,
            cpu_usec: field(
                &fs::read_to_string(self.fleet.join("cpu.stat"))?,
                "usage_usec",
            )?,
            host_available_bytes: super::memory()?.1,
            host_psi_full_us: super::pressure()?,
        })
    }
    pub fn cleanup(&self) -> io::Result<()> {
        for path in [&self.leaf, &self.fleet] {
            match fs::remove_dir(path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => (),
            }
        }
        Ok(())
    }
}
impl Drop for Group {
    fn drop(&mut self) {
        let _ = self.cleanup();
    }
}
pub(super) fn probe(limit: u64) -> Result<String> {
    let g = Group::new(limit)?;
    g.sample(0, 0)?;
    g.cleanup().context("remove temporary cgroup")?;
    Ok("created fleet and child, verified limits and accounting, removed both".into())
}
