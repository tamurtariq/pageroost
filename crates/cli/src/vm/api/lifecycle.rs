//! Linux signals for adaptive checkpoint timing. PSI avg10 is a percentage.
use super::writers;
use pr_policy::lifecycle::{Decision, History, Pressure};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn some(text: &str) -> Option<f32> {
    let mut fields = text
        .lines()
        .find_map(|l| l.strip_prefix("some "))?
        .split_whitespace();
    let v = fields
        .find_map(|s| s.strip_prefix("avg10="))?
        .parse()
        .ok()?;
    (0.0..=100.0).contains(&v).then_some(v)
}

fn busy(host: &Path, group: Option<&Path>, key: &str, threshold: f32) -> bool {
    let high = |file: PathBuf| {
        fs::read_to_string(file)
            .ok()
            .and_then(|s| some(&s))
            .is_some_and(|v| v >= threshold)
    };
    high(host.join(key)) || group.is_some_and(|g| high(g.join(format!("{key}.pressure"))))
}

fn sample() -> Pressure {
    let host = Path::new("/proc/pressure");
    let group = writers::group().map(|p| Path::new("/sys/fs/cgroup").join(p));
    let high = |key, threshold| busy(host, group.as_deref(), key, threshold);
    Pressure {
        memory: high("memory", 1.0),
        io: high("io", 5.0),
        cpu: high("cpu", 20.0),
    }
}

#[derive(Default)]
pub(super) struct Adaptive {
    history: History,
    logged: Option<(u64, Decision)>,
}

impl Adaptive {
    pub fn reason(&self) -> &'static str {
        match self.logged.map(|(_, decision)| decision) {
            Some(Decision::RecentActivity) => "recent_activity",
            Some(Decision::CpuBusy) => "cpu_busy",
            Some(Decision::IoBusy) => "io_busy",
            _ => "adaptive_delay",
        }
    }

    pub fn observe_pause(&mut self, completed: u64, delay: u64) {
        self.history.observe(completed, delay);
    }

    pub fn defer(&mut self, completed: u64, elapsed: u64, delay: u64) -> bool {
        self.observe_pause(completed, delay);
        if elapsed < delay {
            return true;
        }
        // If a writer was unavailable, restored headroom must not put this
        // same pause back into deferral. Admission still rechecks its limits.
        if self
            .logged
            .is_some_and(|(time, decision)| time == completed && !decision.defer())
        {
            return false;
        }
        let decision =
            self.history
                .decide_with_headroom(elapsed, delay, sample(), writers::available());
        if self.logged != Some((completed, decision)) {
            eprintln!("Adaptive checkpoint {decision:?} after {elapsed} ms idle");
            self.logged = Some((completed, decision));
        }
        decision.defer()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_pause_counts_even_if_it_ends_before_the_next_poll() {
        let mut a = Adaptive::default();
        a.observe_pause(100, 4000);
        assert!(a.defer(1500, 500, 4000));
        assert_eq!(
            a.history.decide(4000, 4000, Pressure::default()),
            Decision::RecentActivity
        );
        a.logged = Some((1500, Decision::LowMemory));
        assert!(!a.defer(1500, 4100, 4000));
        assert!(a.defer(2000, 500, 4000));
    }

    #[test]
    fn psi_uses_some_and_rejects_invalid_values() {
        assert_eq!(
            some("full avg10=0.1\nsome avg60=1.0 avg10=5.00 total=234"),
            Some(5.0)
        );
        for invalid in [
            "full avg10=10",
            "some avg10=NaN",
            "some avg10=-1",
            "some avg10=101",
            "some total=123",
        ] {
            assert_eq!(some(invalid), None);
        }
    }

    #[test]
    fn local_or_host_stalls_can_trigger_deferral() {
        let root = std::env::temp_dir().join(format!("pr-psi-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("io.pressure"), "some avg10=5.00").unwrap();
        assert!(busy(&root, Some(&root), "io", 5.0));
        assert!(!busy(&root, None, "io", 5.0));
        fs::write(root.join("cpu"), "some avg10=21.00").unwrap();
        assert!(busy(&root, None, "cpu", 20.0));
        fs::remove_dir_all(root).unwrap();
    }
}
