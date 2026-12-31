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
        if p.memory {
            Decision::LowMemory
        } else if elapsed_ms >= delay_ms.saturating_mul(2) {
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
        assert_eq!(h.decide(7999, 4000, clear), Decision::RecentActivity);
        assert!(!h.decide(8000, 4000, clear).defer());
        h.observe(16101, 4000);
        assert_eq!(h.decide(4000, 4000, clear), Decision::Normal);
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
