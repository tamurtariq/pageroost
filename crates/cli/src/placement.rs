//! Slot-stable vCPU affinity. Never narrow the VMM, API or actor affinity.
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{collections::BTreeMap, fs, io, mem::size_of};

mod adaptive;
mod load;
pub use adaptive::Adaptive;

#[derive(Clone, Serialize)]
pub struct Placement {
    tid: i32,
    cpu: usize,
    allowed: Vec<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    siblings: Option<Vec<usize>>,
}

fn allowed(tid: i32) -> Result<Vec<usize>> {
    // SAFETY: cpu_set_t contains only integer bit fields. The kernel writes
    // at most the supplied size and unused trailing bytes stay clear.
    let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    if unsafe { libc::sched_getaffinity(tid, size_of::<libc::cpu_set_t>(), &mut set) } != 0 {
        return Err(io::Error::last_os_error()).context("read vCPU affinity");
    }
    Ok((0..libc::CPU_SETSIZE as usize)
        .filter(|&cpu| unsafe { libc::CPU_ISSET(cpu, &set) })
        .collect())
}

// First take one allowed thread from every core, then a second, etc.
// A kernel sibling list identifies a core even across sockets and cpusets.
fn order(topology: impl IntoIterator<Item = (usize, String)>) -> Vec<usize> {
    let mut cores = BTreeMap::<String, Vec<usize>>::new();
    for (cpu, siblings) in topology {
        cores.entry(siblings).or_default().push(cpu);
    }
    let mut ranked = Vec::new();
    for cpus in cores.values_mut() {
        cpus.sort_unstable();
        for (rank, &cpu) in cpus.iter().enumerate() {
            ranked.push((rank, cpu));
        }
    }
    ranked.sort_unstable();
    ranked.into_iter().map(|(_, cpu)| cpu).collect()
}

fn core_mask(topology: &[(usize, String)], cpu: usize) -> Vec<usize> {
    // Only CPUs that were permitted at startup are in this map. A sysfs
    // sibling list can name other CPUs that are outside our cpuset.
    let core = &topology.iter().find(|(id, _)| *id == cpu).unwrap().1;
    topology
        .iter()
        .filter(|(_, name)| name == core)
        .map(|(id, _)| *id)
        .collect()
}

pub fn spread(pid: u32, index: usize, allow_siblings: bool) -> Result<Placement> {
    let mut threads = Vec::new();
    for task in fs::read_dir(format!("/proc/{pid}/task"))? {
        let path = task?.path();
        if fs::read_to_string(path.join("comm"))?.trim() == "fc_vcpu 0" {
            threads.push(path.file_name().unwrap().to_string_lossy().parse::<i32>()?);
        }
    }
    ensure!(
        threads.len() == 1,
        "expected exactly one Firecracker vCPU 0"
    );
    let tid = threads[0];
    let original = allowed(tid)?;
    let mut topology = Vec::new();
    for &cpu in &original {
        let list = fs::read_to_string(format!(
            "/sys/devices/system/cpu/cpu{cpu}/topology/thread_siblings_list"
        ))?;
        ensure!(!list.trim().is_empty(), "empty CPU sibling set");
        topology.push((cpu, list.trim().to_owned()));
    }
    let cpu = *order(topology.iter().cloned())
        .get(index)
        .context("slot exceeds allowed CPU count")?;
    let siblings = allow_siblings.then(|| core_mask(&topology, cpu));
    let mask = siblings.as_deref().unwrap_or(std::slice::from_ref(&cpu));
    bind(tid, mask)?;
    Ok(Placement {
        tid,
        cpu,
        allowed: original,
        siblings,
    })
}

fn bind(tid: i32, mask: &[usize]) -> Result<()> {
    ensure!(
        !mask.is_empty() && mask.iter().all(|&cpu| cpu < libc::CPU_SETSIZE as usize),
        "invalid vCPU mask"
    );
    // SAFETY: all CPUs came from the bounded CPU_ISSET enumeration above. Only
    // the identified vCPU of our own live single-vCPU child is affected.
    let result = unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        for &id in mask {
            libc::CPU_SET(id, &mut set);
        }
        libc::sched_setaffinity(tid, size_of::<libc::cpu_set_t>(), &set)
    };
    if result != 0 {
        return Err(io::Error::last_os_error()).context("pin Firecracker vCPU");
    }
    ensure!(allowed(tid)? == mask, "vCPU placement was not applied");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn siblings_never_expand_the_inherited_cpuset() {
        let topology = [(1, "0-1".into()), (2, "2-3".into()), (3, "2-3".into())];
        assert_eq!(core_mask(&topology, 1), [1]);
        assert_eq!(core_mask(&topology, 2), [2, 3]);
        assert_eq!(core_mask(&topology, 3), [2, 3]);
    }

    #[test]
    fn core_first_even_with_sparse_or_partial_siblings() {
        let plan = order([
            (7, "6-7".into()),
            (0, "0-1".into()),
            (1, "0-1".into()),
            (3, "2-3".into()),
            (6, "6-7".into()),
        ]);
        assert_eq!(plan, [0, 3, 6, 1, 7]);
        assert!(plan.get(5).is_none());
    }

    #[test]
    fn wsl_topology_uses_distinct_cores_before_siblings() {
        assert_eq!(
            order((0..8).map(|cpu| (cpu, (cpu / 2).to_string()))),
            [0, 2, 4, 6, 1, 3, 5, 7]
        );
        assert_eq!(order([(4, "4".into()), (2, "2".into())]), [2, 4]);
    }
}
