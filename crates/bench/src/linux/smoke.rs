use super::{cgroup::Group, memory, pressure};
use crate::{
    analysis,
    config::{Host, Inputs, MIB},
    record::{Event, Manifest, json_line},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::VecDeque,
    fs::File,
    io::{Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const LIMIT: u64 = 128 * MIB;
const ALLOCATION: u64 = 32 * MIB;

// The subprocess waits until its PID has been placed in the private leaf.
// Its fixed lifetime also bounds the work if the observing process exits.
pub fn allocate() -> Result<()> {
    let mut start = [0];
    std::io::stdin().read_exact(&mut start)?;
    ensure!(start == [1], "missing allocation signal");
    let mut data = vec![0u8; ALLOCATION as usize];
    for byte in data.iter_mut().step_by(4096) {
        *byte = 1;
    }
    thread::sleep(Duration::from_millis(2500));
    std::hint::black_box(&data);
    Ok(())
}

#[derive(Default)]
struct Watchdog {
    low_since: Option<Duration>,
    history: VecDeque<(Duration, u64)>,
}
impl Watchdog {
    fn check(
        &mut self,
        h: &Host,
        elapsed: Duration,
        available: u64,
        total_us: u64,
        oom: u64,
    ) -> Result<()> {
        ensure!(oom == 0, "fleet OOM");
        if available < u64::from(h.min_host_available_mib) * MIB {
            let start = self.low_since.get_or_insert(elapsed);
            ensure!(
                elapsed - *start < Duration::from_secs(h.distress_seconds.into()),
                "host memory below reserve"
            );
        } else {
            self.low_since = None;
        }
        let window = Duration::from_secs(h.psi_window_s.into());
        self.history.push_back((elapsed, total_us));
        while self.history.len() > 1 && elapsed - self.history[1].0 >= window {
            self.history.pop_front();
        }
        let (start, prev) = self.history[0];
        let span = elapsed - start;
        let stalls = total_us
            .checked_sub(prev)
            .context("PSI counter decreased")?;
        if span >= window {
            ensure!(
                stalls as f64 / span.as_micros() as f64 <= h.max_full_psi_fraction,
                "host PSI full threshold exceeded"
            );
        }
        Ok(())
    }
}

struct Helper(Child);
impl Drop for Helper {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}
fn nanos(start: Instant) -> u64 {
    start.elapsed().as_nanos() as u64
}

fn observe(
    dir: &Path,
    group: &Group,
    inputs: &Inputs,
    events: &mut File,
    start: Instant,
) -> Result<()> {
    let mut samples = File::create_new(dir.join("samples.jsonl"))?;
    let period = Duration::from_millis(inputs.config.measurement.fleet_sample_ms.into());
    let first = group.sample(0, nanos(start))?;
    json_line(events, &Event::Start { t_ns: first.t_ns })?;
    json_line(&mut samples, &first)?;
    let (stop_tx, stop_rx) = mpsc::channel();
    let (error_tx, error_rx) = mpsc::channel();
    thread::scope(|scope| -> Result<()> {
        let sampler = scope.spawn(move || {
            let result = sample_loop(group, &mut samples, start, period, stop_rx);
            if result.is_err() {
                let _ = error_tx.send(());
            }
            result
        });
        // Watchdog is outside the fleet and independent of the sampling thread.
        let command = (|| -> Result<()> {
            let mut child = Helper(
                Command::new(std::env::current_exe()?)
                    .arg("memory-helper")
                    .stdin(Stdio::piped())
                    .spawn()?,
            );
            group.attach(child.0.id())?;
            let mut watch = Watchdog::default();
            let mut exit = None;
            loop {
                let now = start.elapsed();
                ensure!(now < Duration::from_secs(12), "helper deadline exceeded");
                ensure!(error_rx.try_recv().is_err(), "sampler failed");
                watch.check(
                    &inputs.config.host,
                    now,
                    memory()?.1,
                    pressure()?,
                    group.oom()?,
                )?;
                if now >= period
                    && let Some(mut stdin) = child.0.stdin.take()
                {
                    stdin.write_all(&[1])?;
                }
                if exit.is_none()
                    && let Some(status) = child.0.try_wait()?
                {
                    json_line(
                        events,
                        &Event::Command {
                            t_ns: nanos(start),
                            ok: status.success(),
                        },
                    )?;
                    ensure!(status.success(), "helper failed: {status}");
                    exit = Some(now);
                }
                if exit.is_some_and(|t| now - t >= period) {
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
            Ok(())
        })();
        let _ = stop_tx.send(());
        let last = sampler
            .join()
            .map_err(|_| anyhow::anyhow!("sampler panicked"))??;
        command?;
        ensure!(
            last.1.saturating_sub(first.fleet_bytes) >= ALLOCATION * 3 / 4
                && last.2.saturating_sub(first.leaf_bytes) >= ALLOCATION * 3 / 4,
            "helper allocation not visible in both parent and leaf"
        );
        json_line(events, &Event::End { t_ns: last.0 })
    })
}

fn sample_loop(
    group: &Group,
    f: &mut File,
    start: Instant,
    period: Duration,
    stop: mpsc::Receiver<()>,
) -> Result<(u64, u64, u64)> {
    let mut slot = 0u64;
    let mut peak = 0;
    let mut leaf = 0;
    loop {
        let deadline = period * (slot + 1) as u32;
        let done = !matches!(
            stop.recv_timeout(deadline.saturating_sub(start.elapsed())),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        let t_ns = nanos(start);
        slot = (slot + 1).max(t_ns / period.as_nanos() as u64);
        let s = group.sample(slot, t_ns)?;
        json_line(f, &s)?;
        peak = peak.max(s.fleet_bytes);
        leaf = leaf.max(s.leaf_bytes);
        if done {
            return Ok((t_ns, peak, leaf));
        }
    }
}
pub fn smoke(inputs: &Inputs, out: &Path) -> Result<()> {
    let (ram, available) = memory()?;
    ensure!(
        available >= u64::from(inputs.config.host.min_host_available_mib) * MIB + LIMIT,
        "insufficient headroom for bounded smoke"
    );
    let dir = Manifest::create(out, inputs, ram, LIMIT, ALLOCATION)?;
    eprintln!("Attempt: {}", dir.display());
    let mut events = File::create_new(dir.join("events.jsonl"))?;
    let start = Instant::now();
    let result = (|| -> Result<()> {
        let group = Group::new(LIMIT)?;
        let result = observe(&dir, &group, inputs, &mut events, start);
        group.cleanup().context("remove helper cgroups")?;
        result?;
        let report = analysis::summarize(&dir)?;
        ensure!(report.passed, "helper failed");
        println!("{}", serde_json::to_string_pretty(&report)?);
        Ok(())
    })();
    if let Err(e) = result {
        json_line(
            &mut events,
            &Event::Abort {
                t_ns: nanos(start),
                reason: format!("{e:#}"),
            },
        )?;
        bail!("{e:#}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pressure_and_oom() {
        let h = Inputs::parse(include_str!("../../../../bench/mvp.toml").into())
            .unwrap()
            .config
            .host;
        let mut w = Watchdog::default();
        w.check(&h, Duration::ZERO, 0, 0, 0).unwrap();
        assert!(w.check(&h, Duration::from_secs(3), 0, 0, 0).is_err());
        assert!(
            w.check(&h, Duration::from_secs(10), u64::MAX, 1_100_000, 0)
                .is_err()
        );
        assert!(
            w.check(&h, Duration::from_secs(11), u64::MAX, 1_100_000, 1)
                .is_err()
        );
    }
}
