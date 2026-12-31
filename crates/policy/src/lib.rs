//! All timestamps are monotonic milliseconds in the same boot.
pub mod lifecycle;
pub const TICK: u64 = 250;
pub const PROBE: u64 = 1000;
pub const WAKE: u64 = 2000;
pub const POLL: u64 = 20;
pub const TOLERANCE: u64 = 16;
const WAIT_TTL: u64 = 30000;

/// Additional limits can only reduce the M3 target or delay eligibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    cap_mib: u64,
    idle_ms: u64,
}
impl Limits {
    pub const M3: Self = Self {
        cap_mib: 1024,
        idle_ms: 3000,
    };
    pub const PULSE: Self = Self {
        cap_mib: 832,
        idle_ms: 3000,
    };

    pub fn new(cap_mib: u64, idle_ms: u64) -> Result<Self, &'static str> {
        if !(128..=Self::M3.cap_mib).contains(&cap_mib) || !cap_mib.is_multiple_of(64) {
            return Err("max-balloon-mib must be a multiple of 64 in 128..=1024");
        }
        if !(Self::M3.idle_ms..=WAIT_TTL - TICK).contains(&idle_ms) {
            return Err("idle-ms must be in 3000..=29750");
        }
        Ok(Self { cap_mib, idle_ms })
    }
    pub fn cap_mib(self) -> u64 {
        self.cap_mib
    }
    pub fn idle_ms(self) -> u64 {
        self.idle_ms
    }
}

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
    Pulse,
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
    limits: Limits,
    ram: u64,
    epoch: u64,
    until: Option<u64>,
    quiet: Option<u64>,
    samples: [Option<(u64, u64, u64)>; 2],
    attempted: bool,
    skip_next: bool,
    flight: Option<Inflation>,
}
impl Policy {
    pub fn adaptive(ram: u64, limits: Limits) -> Self {
        Self {
            limits,
            ..Self::new(Mode::Adaptive, ram)
        }
    }
    pub fn pulse(ram: u64, limits: Limits) -> Self {
        Self {
            limits,
            ..Self::new(Mode::Pulse, ram)
        }
    }
    pub fn new(mode: Mode, ram: u64) -> Self {
        Self {
            mode,
            limits: if mode == Mode::Pulse {
                Limits::PULSE
            } else {
                Limits::M3
            },
            ram,
            epoch: 0,
            until: None,
            quiet: None,
            samples: [None; 2],
            attempted: false,
            skip_next: false,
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
            // A command paid for the last restoration. Leave this whole wait
            // to native reporting, including any renewal of its token.
            self.attempted = std::mem::take(&mut self.skip_next);
        }
        self.until = Some(now.saturating_add(WAIT_TTL));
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
        let interrupted = self.flight.take().is_some();
        if interrupted && self.mode == Mode::Pulse {
            self.skip_next = true;
        }
        interrupted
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
                if self.mode == Mode::Pulse {
                    // Evicted cache pages stay cold after deflation. Return
                    // capacity now, without seeing the next command's ETA.
                    self.flight = None;
                    return Restore("settled");
                }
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
        if now.saturating_sub(since) < self.limits.idle_ms {
            return Hold("cooling");
        }
        self.attempted = true;
        if requested != 0 || actual != 0 {
            return Hold("not_zero");
        }
        let mut amount = target(self.ram, a.min(b));
        if matches!(self.mode, Mode::Adaptive | Mode::Pulse) {
            // Test headroom against the smaller amount we would actually request.
            amount = amount.min(self.limits.cap_mib);
        }
        if amount == 0 {
            return Hold("reserve");
        }
        // Native reporting can already return free pages. Avoid a wake penalty
        // unless both samples suggest the balloon would also displace file cache.
        // Available minus file pages is a heuristic, not an observed saving.
        if matches!(self.mode, Mode::Adaptive | Mode::Pulse) && loose_a.max(loose_b) >= amount {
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
