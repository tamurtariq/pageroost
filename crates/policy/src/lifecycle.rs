//! Optional second-stage policy. A paused session can defer a checkpoint,
//! but never checkpoint before its configured delay or bypass writer limits.

#[derive(Default, Clone, Copy, Debug)]
pub struct Pressure {
    pub memory: bool,
    pub cpu: bool,
    pub io: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    RecentActivity,
    CpuBusy,
    IoBusy,
    LowMemory,
    Deadline,
    Normal,
}

impl Decision {
    pub fn defer(self) -> bool {
        matches!(self, Self::RecentActivity | Self::CpuBusy | Self::IoBusy)
    }
}

#[derive(Default)]
pub struct History {
    last: Option<u64>,
    recent: bool,
}

impl History {
    /// Call only for a paused guest. Repeated polling of the same completion
    /// must not be confused with another tool call. Intervals include work.
    pub fn observe(&mut self, completed_ms: u64, delay_ms: u64) {
        if self.last != Some(completed_ms) {
            self.recent = self.last.is_some_and(|prev| {
                completed_ms > prev && completed_ms - prev <= delay_ms.saturating_mul(2)
            });
            self.last = Some(completed_ms);
        }
    }

    /// Called after the ordinary timer is due, before acquiring a writer.
    pub fn decide(&self, elapsed_ms: u64, delay_ms: u64, p: Pressure) -> Decision {
        self.decide_with_headroom(elapsed_ms, delay_ms, p, Some(u64::MAX))
    }

    /// Spend less time retaining a paused VMM when the fleet is filling up.
    /// Unknown headroom must never buy extra time.
    pub fn decide_with_headroom(
        &self,
        elapsed_ms: u64,
        delay_ms: u64,
        p: Pressure,
        available_bytes: Option<u64>,
    ) -> Decision {
        let mib = available_bytes.unwrap_or_default() / (1024 * 1024);
        let extension = if mib < 1024 { 500 } else { 1000 };
        if p.memory || mib < 384 {
            Decision::LowMemory
        } else if elapsed_ms.saturating_sub(delay_ms) >= extension {
            Decision::Deadline
        } else if p.io {
            Decision::IoBusy
        } else if p.cpu {
            Decision::CpuBusy
        } else if self.recent {
            Decision::RecentActivity
        } else {
            Decision::Normal
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_expires_and_polling_is_not_work() {
        let mut h = History::default();
        let clear = Pressure::default();
        h.observe(100, 4000);
        h.observe(100, 4000);
        assert_eq!(h.decide(4000, 4000, clear), Decision::Normal);
        h.observe(8100, 4000);
        h.observe(8100, 4000);
        assert_eq!(h.decide(4999, 4000, clear), Decision::RecentActivity);
        assert_eq!(h.decide(5000, 4000, clear), Decision::Deadline);
        assert!(!h.decide(8000, 4000, clear).defer());
        h.observe(16101, 4000);
        assert_eq!(h.decide(4000, 4000, clear), Decision::Normal);
    }

    #[test]
    fn headroom_bounds_activity_and_busy_deferral() {
        let mut h = History::default();
        h.observe(100, 4000);
        h.observe(2300, 4000);
        for p in [
            Pressure::default(),
            Pressure {
                cpu: true,
                ..Default::default()
            },
            Pressure {
                io: true,
                ..Default::default()
            },
        ] {
            let decide = |ms, mib: u64| h.decide_with_headroom(ms, 4000, p, Some(mib << 20));
            assert_eq!(
                h.decide_with_headroom(4000, 4000, p, None),
                Decision::LowMemory
            );
            assert_eq!(decide(4000, 383), Decision::LowMemory);
            assert!(decide(4499, 384).defer());
            assert_eq!(decide(4500, 1023), Decision::Deadline);
            assert!(decide(4500, 1024).defer());
            assert_eq!(decide(5000, 1024), Decision::Deadline);
        }
    }

    #[test]
    fn pressure_rechecked_and_bounded() {
        let mut h = History::default();
        let mut p = Pressure {
            cpu: true,
            ..Pressure::default()
        };
        assert_eq!(h.decide(4000, 4000, p), Decision::CpuBusy);
        p.io = true;
        assert_eq!(h.decide(4000, 4000, p), Decision::IoBusy);
        assert_eq!(h.decide(8000, 4000, p), Decision::Deadline);
        h.observe(100, 4000);
        h.observe(3000, 4000);
        p.memory = true;
        assert_eq!(h.decide(4000, 4000, p), Decision::LowMemory);
        assert!(!h.decide(4000, 4000, p).defer());
    }
}
