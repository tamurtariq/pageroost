//! M3 v1. All timestamps are monotonic milliseconds in the same boot.
pub const TICK: u64 = 250;
pub const PROBE: u64 = 1000;
pub const WAKE: u64 = 2000;
pub const POLL: u64 = 20;
pub const TOLERANCE: u64 = 16;

pub fn target(ram: u64, available: u64) -> u64 {
    let cap = ram.saturating_sub(768).min(ram / 2);
    let mib = cap.min(available.saturating_sub(384)) / 64 * 64;
    if mib < 128 { 0 } else { mib }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Observe,
    Declared,
    Adaptive,
    Timer,
    Shadow,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    Hold(&'static str),
    Inflate(u64),
    WouldInflate(u64),
    Restore(&'static str),
}
#[derive(Clone, Copy, Debug)]
struct Inflation {
    start: u64,
    last: u64,
    peak: u64,
    target: u64,
    reduced: bool,
}

#[derive(Debug)]
pub struct Policy {
    mode: Mode,
    ram: u64,
    epoch: u64,
    until: Option<u64>,
    quiet: Option<u64>,
    samples: [Option<(u64, u64, u64)>; 2],
    attempted: bool,
    flight: Option<Inflation>,
}
impl Policy {
    pub fn new(mode: Mode, ram: u64) -> Self {
        Self {
            mode,
            ram,
            epoch: 0,
            until: None,
            quiet: None,
            samples: [None; 2],
            attempted: false,
            flight: None,
        }
    }
    fn reset(&mut self, at: Option<u64>) {
        self.quiet = at;
        self.samples = [None; 2];
        self.attempted = false;
    }
    pub fn begin(&mut self, now: u64, epoch: u64) {
        if epoch <= self.epoch || self.mode == Mode::Timer {
            return;
        }
        self.epoch = epoch;
        if self.until.is_none_or(|t| t <= now) && self.flight.is_none() {
            self.reset(Some(now));
        }
        self.until = Some(now.saturating_add(30000));
    }
    pub fn end(&mut self, epoch: u64) -> bool {
        if self.mode == Mode::Timer || self.epoch != epoch || self.until.is_none() {
            return false;
        }
        self.arrive()
    }
    /// A true return requires a serialized, acknowledged zero before dispatch.
    pub fn arrive(&mut self) -> bool {
        self.until = None;
        self.reset(None);
        self.flight.take().is_some()
    }
    pub fn exit(&mut self, now: u64) {
        self.reset(Some(now));
    }
    pub fn probe(&mut self, now: u64, available: Option<u64>, file_mib: u64, busy: bool) {
        if busy || available.is_none_or(|m| m < 192) {
            self.samples = [None; 2];
            if self.quiet.is_some() {
                self.quiet = Some(now)
            }
        } else {
            if self.samples[1].is_some_and(|(t, _, _)| now.saturating_sub(t) > 2000) {
                self.samples = [None; 2];
                if self.quiet.is_some() {
                    self.quiet = Some(now)
                }
            }
            if self.samples[1].is_none_or(|(t, _, _)| now > t) {
                self.samples = [
                    self.samples[1],
                    available.map(|m| (now, m, m.saturating_sub(file_mib))),
                ];
            }
        }
    }
    fn abort(&mut self, reason: &'static str) -> Decision {
        if self.flight.take().is_some() {
            Decision::Restore(reason)
        } else {
            Decision::Hold(reason)
        }
    }
    pub fn tick(&mut self, now: u64, requested: u64, actual: u64) -> Decision {
        use Decision::*;
        if self.mode == Mode::Observe {
            return Hold("observe");
        }
        if self.mode != Mode::Timer {
            let Some(until) = self.until else {
                return Hold("unlabelled");
            };
            if now >= until {
                self.until = None;
                return self.abort("expired");
            }
        }
        let Some(since) = self.quiet else {
            return Hold("no_exit");
        };
        let [Some((_, a, loose_a)), Some((last, b, loose_b))] = self.samples else {
            return self.abort("missing_or_busy");
        };
        if now.saturating_sub(last) > 2000 {
            return self.abort("stale");
        }
        if let Some(f) = &mut self.flight {
            if requested != f.target || actual > f.target + TOLERANCE || actual + TOLERANCE < f.peak
            {
                return self.abort("unexpected_size");
            }
            if !f.reduced && now.saturating_sub(f.start) > 5000 {
                return self.abort("timeout");
            }
            if actual.abs_diff(f.target) <= TOLERANCE {
                f.peak = f.peak.max(actual);
                f.reduced = true;
                return Hold("reduced");
            }
            if f.reduced {
                return self.abort("auto_deflate");
            }
            if actual > f.peak {
                f.peak = actual;
                f.last = now;
            }
            if now.saturating_sub(f.last) >= 2000 {
                return self.abort("stall");
            }
            return Hold("inflating");
        }
        if self.attempted {
            return Hold("spent");
        }
        if now.saturating_sub(since) < 3000 {
            return Hold("cooling");
        }
        self.attempted = true;
        if requested != 0 || actual != 0 {
            return Hold("not_zero");
        }
        let amount = target(self.ram, a.min(b));
        if amount == 0 {
            return Hold("reserve");
        }
        // Native reporting can already return free pages. Avoid a wake penalty
        // unless both samples suggest the balloon would also displace file cache.
        // Available minus file pages is a heuristic, not an observed saving.
        if self.mode == Mode::Adaptive && loose_a.max(loose_b) >= amount {
            return Hold("free_headroom");
        }
        if self.mode == Mode::Shadow {
            return WouldInflate(amount);
        }
        self.flight = Some(Inflation {
            start: now,
            last: now,
            peak: 0,
            target: amount,
            reduced: false,
        });
        Inflate(amount)
    }
}
#[cfg(test)]
mod tests;
