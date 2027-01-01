//! The VM supervisor owns expiry. The API may disconnect or restart at any time.
use super::super::{Slot, Work, job};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, TryLockError},
    io::{self, Write},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

// Admission has completed. A scheduling hint must never invalidate a wake.
fn place_after_restore(
    slot: Slot,
    python: bool,
    enabled: bool,
    apply: impl FnOnce(usize) -> Result<()>,
) {
    if !python || !enabled {
        return;
    }
    let Some(index) = super::super::SLOTS.iter().position(|s| s.cid == slot.cid) else {
        eprintln!("Restore CPU placement unavailable: unknown slot");
        return;
    };
    match apply(index) {
        Ok(()) => eprintln!("Restore CPU siblings slot={index}"),
        Err(e) => eprintln!("Restore CPU placement unavailable: {e:#}"),
    }
}

#[test]
fn placement_is_optional_and_failure_is_nonfatal() {
    let mut slot = super::super::FIRST;
    for (python, enabled) in [(true, false), (false, true), (false, false)] {
        place_after_restore(slot, python, enabled, |_| {
            panic!("unexpected affinity change")
        });
    }
    slot.cid = 0;
    place_after_restore(slot, true, true, |_| panic!("invalid slot"));
    for (index, slot) in super::super::SLOTS.into_iter().enumerate() {
        let mut seen = None;
        place_after_restore(slot, true, true, |actual| {
            seen = Some(actual);
            anyhow::bail!("restricted cpuset")
        });
        assert_eq!(seen, Some(index));
    }
}

pub(super) fn now() -> Result<u64> {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: t is writable. CLOCK_BOOTTIME includes host suspend time.
    if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut t) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(t.tv_sec as u64 * 1000 + t.tv_nsec as u64 / 1_000_000)
}

#[derive(Serialize, Deserialize, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub(super) struct Config {
    pub uid: u32,
    #[serde(default)]
    pub idle_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_ms: Option<u64>,
    // Omit false to preserve the serialized binding in existing checkpoints.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub adaptive_idle: bool,
    pub runtime: String,
    pub ttl_s: u32,
    pub source_hash: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Lease {
    pub config: Config,
    pub name: String,
    pub generation: String,
    pub until: u64,
}

impl Lease {
    pub fn read(base: &Path) -> Result<Self> {
        Ok(serde_json::from_slice(&fs::read(base.join("agent.json"))?)?)
    }

    pub fn renew(&mut self, base: &Path, time: u64) -> Result<()> {
        ensure!(self.until > time, "expired");
        self.until = time + u64::from(self.config.ttl_s) * 1000;
        let tmp = base.join("agent.new");
        let mut file = File::create(&tmp)?;
        file.write_all(&serde_json::to_vec(self)?)?;
        file.sync_all()?;
        fs::rename(tmp, base.join("agent.json"))?;
        File::open(base)?.sync_all()?;
        Ok(())
    }
}

// Pin all writes and locks to the same directory, including during slot reuse.
pub(super) struct Gate {
    dir: File,
    _guard: File,
    pub base: PathBuf,
    pub lease: Lease,
}

impl Gate {
    // The marker belongs to this pause and is removed on wake. Reserve a
    // small fixed field so a low-space deferral needs no new directory entry.
    pub fn deferral(&self) -> Result<Option<String>> {
        let reason = fs::read_to_string(self.base.join("agent.paused"))?;
        Ok((!reason.trim().is_empty()).then(|| reason.trim().to_owned()))
    }

    pub fn defer(&self, reason: &str) {
        let update = || -> Result<()> {
            if self.deferral()?.as_deref() != Some(reason) {
                let mut f = File::options()
                    .write(true)
                    .open(self.base.join("agent.paused"))?;
                f.write_all(format!("{reason:<32}").as_bytes())?;
            }
            Ok(())
        };
        if let Err(e) = update() {
            eprintln!("Cannot record checkpoint deferral: {e:#}");
        }
    }

    pub fn open(slot: Slot) -> Result<Self> {
        let dir = File::open(slot.base)?;
        let base = Path::new("/proc/self/fd").join(dir.as_raw_fd().to_string());
        let guard = File::open(base.join("agent.lock"))?;
        guard.lock()?;
        let lease = Lease::read(&base)?;
        ensure!(
            fs::read_to_string(base.join("name"))? == lease.name,
            "session changed"
        );
        Ok(Self {
            dir,
            _guard: guard,
            base,
            lease,
        })
    }

    pub fn admit(&self, generation: &str) -> Result<u64> {
        ensure!(self.lease.generation == generation, "stale_generation");
        let time = now()?;
        ensure!(time < self.lease.until, "expired");
        ensure!(!self.base.join("stopping").try_exists()?, "stopping");
        Ok(time)
    }

    pub fn flight(&self) -> Result<File> {
        let f = File::options()
            .read(true)
            .write(true)
            .open(self.base.join("agent.flight"))?;
        match f.try_lock() {
            Ok(()) => Ok(f),
            Err(TryLockError::WouldBlock) => anyhow::bail!("busy"),
            Err(TryLockError::Error(e)) => Err(e.into()),
        }
    }

    pub fn stop(self) -> Result<File> {
        File::create_new(self.base.join("stopping"))?;
        Ok(self.dir)
    }
}

pub(super) fn await_removal(dir: File) -> Result<()> {
    let start = Instant::now();
    while dir.metadata()?.nlink() != 0 {
        ensure!(start.elapsed() < Duration::from_secs(7), "shutdown_pending");
        std::thread::sleep(Duration::from_millis(25));
    }
    Ok(())
}

pub(in crate::vm) struct Timer {
    next: Instant,
    until: u64,
    idle: Option<u64>,
    trimmed: bool,
    failed: bool,
    lifecycle: super::lifecycle::Adaptive,
    pub(super) cache: super::snapshot::Cache,
}

pub(in crate::vm) fn install(slot: Slot, name: &str, boot: &str) -> Result<Option<Timer>> {
    let Some(raw) = std::env::var_os("PAGEROOST_API_LEASE") else {
        return Ok(None);
    };
    let config: Config = serde_json::from_str(raw.to_str().context("invalid lease")?)?;
    ensure!(
        config.uid != 0 && (2..=3600).contains(&config.ttl_s),
        "invalid lease"
    );
    let mut lease = Lease {
        config,
        name: name.into(),
        generation: boot.into(),
        until: u64::MAX,
    };
    let base = Path::new(slot.base);
    File::create_new(base.join("agent.lock"))?;
    let flight = File::create_new(base.join("agent.flight"))?;
    let idle = lease.config.idle_ms;
    if let Some(delay) = idle {
        super::idle::validate(delay, lease.config.ttl_s)?;
        super::idle::touch(&flight)?;
        File::create_new(base.join("agent.enabled"))?;
    }
    lease.renew(base, now()?)?;
    Ok(Some(Timer {
        next: Instant::now(),
        until: lease.until,
        idle,
        trimmed: false,
        failed: false,
        lifecycle: Default::default(),
        cache: Default::default(),
    }))
}

impl Timer {
    pub(super) fn parked(lease: &Lease) -> Self {
        Self {
            next: Instant::now(),
            until: lease.until,
            idle: lease.config.idle_ms,
            trimmed: true,
            failed: false,
            lifecycle: Default::default(),
            cache: Default::default(),
        }
    }
    pub(super) fn expired(&mut self, jail: &mut super::super::Jail) -> Result<bool> {
        let slot = jail.slot;
        if jail.child.is_none() {
            if now()? < self.until && !Path::new(slot.base).join("restore.request").try_exists()? {
                return Ok(false);
            }
        } else if Instant::now() < self.next {
            return Ok(false);
        }
        self.next =
            Instant::now() + Duration::from_millis(if self.idle.is_some() { 50 } else { 250 });
        // Heartbeats can only extend a live lease. Leave the disk and locks
        // alone until the last observed deadline, including while idle.
        if now()? < self.until && self.idle.is_none() {
            return Ok(false);
        }
        let gate = Gate::open(slot)?;
        self.until = gate.lease.until;
        if gate.base.join("stopping").try_exists()? {
            return Ok(true);
        }
        if jail.child.is_none() {
            if now()? >= self.until {
                return Ok(true);
            }
            // Join after releasing the gate so clients need not wait for advice.
            let _advice = super::snapshot::service(jail, &gate, &mut self.cache)?;
            let python = gate.lease.config.runtime == "python";
            drop(gate);
            if let Some(child) = &jail.child {
                // Only after verification and admission. Placement is advisory
                // and lasts for this VMM, never the supervisor or next boot.
                place_after_restore(
                    slot,
                    python,
                    super::super::sessions::sibling_restore(),
                    |index| crate::placement::spread(child.id(), index, true).map(drop),
                );
                self.cache.after_wake(slot, child.id(), python);
            }
            return Ok(false);
        }
        if now()? < self.until {
            if let Some(delay) = self.idle {
                if !self.failed
                    && let Some(ms) = gate.lease.config.snapshot_ms
                    && super::idle::marked(&gate)?
                {
                    let completed = super::snapshot::last_activity(&gate)?;
                    let elapsed = now()?.saturating_sub(completed);
                    let defer = if gate.lease.config.adaptive_idle {
                        self.lifecycle.defer(completed, elapsed, ms)
                    } else {
                        elapsed < ms
                    };
                    if defer {
                        if elapsed >= ms {
                            gate.defer(self.lifecycle.reason());
                        }
                        self.next = Instant::now() + Duration::from_millis(250);
                        return Ok(false);
                    }
                    // On contention return to the supervisor loop. The next tick
                    // rechecks activity, lease and pause state under a fresh gate.
                    let _writer = match super::writers::acquire() {
                        Ok(Some(permit)) => permit,
                        Ok(None) => {
                            gate.defer("writer_busy");
                            return Ok(false);
                        }
                        Err(error) => {
                            gate.defer(if error.is::<super::writers::InsufficientSpace>() {
                                "insufficient_space"
                            } else {
                                "admission_error"
                            });
                            eprintln!("Deferring checkpoint admission: {error:#}");
                            self.next = Instant::now() + Duration::from_secs(1);
                            return Ok(false);
                        }
                    };
                    use super::snapshot::SaveError;
                    match super::snapshot::save(jail, &gate, &mut self.cache) {
                        Ok(()) => {}
                        Err(SaveError::BeforeCapture(error)) => {
                            gate.defer("preparation_failed");
                            eprintln!("Deferring checkpoint before capture: {error:#}");
                            self.next = Instant::now() + Duration::from_secs(1);
                        }
                        Err(SaveError::CaptureAttempted(error)) => {
                            if super::snapshot::saved(&gate)? {
                                return Err(error);
                            }
                            // Capturing a diff can reset KVM dirty bits even on failure.
                            // Do not attempt another incremental save on this VM.
                            self.failed = true;
                            eprintln!("Disabling snapshots for this lease: {error:#}");
                            File::create_new(gate.base.join("snapshot.failed"))?;
                        }
                    }
                    return Ok(false);
                }
                match super::idle::tick(&gate, slot, delay) {
                    Ok(wait) => {
                        self.next = Instant::now() + Duration::from_millis(wait.clamp(50, 250));
                        let adaptive = gate.lease.config.adaptive_idle && !self.failed;
                        let paused = (!self.trimmed || adaptive) && super::idle::marked(&gate)?;
                        // Record an automatic pause before releasing the gate.
                        // The next request may wake it before our next tick.
                        if paused
                            && adaptive
                            && let Some(ms) = gate.lease.config.snapshot_ms
                        {
                            self.lifecycle
                                .observe_pause(super::snapshot::last_activity(&gate)?, ms);
                        }
                        if !self.trimmed && paused {
                            // Never make the first returning tool wait behind
                            // filesystem writeback, even on a congested host.
                            drop(gate);
                            super::idle::shed_boot_cache(slot);
                            self.trimmed = true;
                        }
                    }
                    Err(e) => {
                        eprintln!("Skipping idle transition: {e:#}");
                        self.next = Instant::now() + Duration::from_millis(250);
                    }
                }
            }
            return Ok(false);
        }
        // A request admitted before expiry gets its bounded execution window.
        // The API might have died, dropping its lock while PID 1 was still busy.
        let flight = File::open(gate.base.join("agent.flight"))?;
        match flight.try_lock() {
            Err(TryLockError::WouldBlock) => return Ok(false),
            Err(TryLockError::Error(e)) => return Err(e.into()),
            Ok(()) => {}
        }
        super::idle::wake(&gate, slot)?;
        if job(Path::new(slot.root), &gate.lease.generation, Work::Status)?
            .active
            .is_some()
        {
            return Ok(false);
        }
        eprintln!("Agent lease expired for {}", gate.lease.name);
        Ok(true)
    }
}
