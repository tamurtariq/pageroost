//! One serialized writer per supervised VM. The root-only control socket sits
//! outside the VMM jail. A disconnected client never causes a command retry.
pub mod admission;
use crate::transport::{self, Stats, patch, stats};
use anyhow::{Context, Result, bail, ensure};
use pr_policy::{Decision, Limits, Mode, POLL, PROBE, Policy, TICK, TOLERANCE, WAKE};
use pr_protocol::{Action, Job, Op, Outcome, Reply, VERSION, receive, send};
use serde_json::{Value, json};
#[cfg(test)]
mod tests;
use std::{
    fs::File,
    io::{self, Write},
    os::unix::{
        io::AsRawFd,
        net::{UnixListener, UnixStream},
    },
    path::Path,
    thread,
    time::Duration,
};

fn disconnected(e: &anyhow::Error) -> bool {
    e.downcast_ref::<io::Error>().is_some_and(|e| {
        matches!(
            e.kind(),
            io::ErrorKind::ConnectionReset
                | io::ErrorKind::UnexpectedEof
                | io::ErrorKind::BrokenPipe
        )
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Control {
    Off,
    Observe,
    Shadow,
    Declared,
    Adaptive,
    /// Restore immediately after reclaim settles, during the declared wait.
    Pulse,
    Timer,
}

#[derive(Clone, Copy)]
pub struct Config {
    pub policy: Control,
    pub limits: Limits,
    pub persistent: bool,
    pub spread_vcpus: bool,
    pub allow_siblings: bool,
    pub adaptive_cpu: bool,
    pub isolate_cold_start: bool,
    pub contention_aware: bool,
    pub limit_builds: bool,
    pub adaptive_admission: bool,
}
impl Config {
    pub fn new(policy: Control, cap: Option<u64>, idle: Option<u64>) -> Result<Self> {
        ensure!(
            matches!(policy, Control::Adaptive | Control::Pulse)
                || (cap.is_none() && idle.is_none()),
            "--max-balloon-mib and --idle-ms require --policy adaptive or pulse"
        );
        let defaults = if policy == Control::Pulse {
            Limits::PULSE
        } else {
            Limits::M3
        };
        let limits = Limits::new(
            cap.unwrap_or(defaults.cap_mib()),
            idle.unwrap_or(defaults.idle_ms()),
        )
        .map_err(anyhow::Error::msg)?;
        Ok(Self {
            policy,
            limits,
            persistent: false,
            spread_vcpus: false,
            allow_siblings: false,
            adaptive_cpu: false,
            isolate_cold_start: false,
            contention_aware: false,
            limit_builds: false,
            adaptive_admission: false,
        })
    }
}
fn ns() -> u64 {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: t is valid writable storage for CLOCK_MONOTONIC.
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) },
        0
    );
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}
fn ms() -> u64 {
    ns() / 1_000_000
}

pub fn submit(base: &Path, boot: &str, action: Action) -> Result<Outcome> {
    let mut stream = UnixStream::connect(base.join("control.sock"))?;
    let budget = match action {
        Action::Exec { timeout_ms, .. } => timeout_ms.clamp(10_000, pr_protocol::MAX_TOOL_MS),
        _ => 10_000,
    };
    stream.set_read_timeout(Some(Duration::from_millis(u64::from(budget) + 5000)))?;
    stream.set_write_timeout(Some(Duration::from_secs(1)))?;
    send(
        &mut stream,
        &Job {
            version: VERSION,
            boot_id: boot.into(),
            action,
        },
    )?;
    let out: Outcome = receive(&mut stream)?;
    ensure!(out.boot_id == boot, "stale actor");
    Ok(out)
}

pub struct Actor<'a> {
    limit_builds: bool,
    admission_feedback: Option<admission::Feedback>,
    pub cpu: Option<crate::placement::Adaptive>,
    channel: Option<transport::Session>,
    root: &'a Path,
    hello: &'a Reply,
    device: bool,
    control: Control,
    listener: UnixListener,
    log: File,
    policy: Policy,
    next_tick: u64,
    next_probe: u64,
    last: Stats,
    expected: u64,
    available: u64,
}
impl<'a> Actor<'a> {
    pub fn open(
        base: &Path,
        root: &'a Path,
        hello: &'a Reply,
        config: Config,
        device: bool,
    ) -> Result<Self> {
        let control = config.policy;
        let mode = match control {
            Control::Off => bail!("controller disabled"),
            Control::Declared => Mode::Declared,
            Control::Adaptive => Mode::Adaptive,
            Control::Pulse => Mode::Pulse,
            Control::Timer => Mode::Timer,
            Control::Observe => Mode::Observe,
            Control::Shadow => Mode::Shadow,
        };
        ensure!(
            hello.activity.is_some(),
            "controller needs M3 guest telemetry"
        );
        let listener = UnixListener::bind(base.join("control.sock"))?;
        let log = File::create_new(base.join("policy.jsonl"))?;
        let mut actor = Self {
            limit_builds: config.limit_builds,
            admission_feedback: config.adaptive_admission.then(admission::Feedback::default),
            cpu: None,
            channel: config.persistent.then(transport::Session::default),
            root,
            hello,
            device,
            control,
            listener,
            log,
            policy: match mode {
                Mode::Adaptive => Policy::adaptive(2048, config.limits),
                Mode::Pulse => Policy::pulse(2048, config.limits),
                _ => Policy::new(mode, 2048),
            },
            next_tick: 0,
            next_probe: 0,
            last: Stats::default(),
            expected: 0,
            available: 0,
        };
        actor.tick()?;
        Ok(actor)
    }
    fn record(&mut self, mut line: Value) -> Result<()> {
        line["ns"] = ns().into();
        line["boot"] = self.hello.boot_id.clone().into();
        writeln!(self.log, "{line}")?;
        Ok(())
    }
    fn refresh(&mut self) -> Result<()> {
        if self.device {
            self.last = match stats(self.root) {
                Err(e) if disconnected(&e) => {
                    self.record(json!({"event":"retry","source":"stats","error":e.to_string()}))?;
                    stats(self.root)
                }
                other => other,
            }
            .context("reading balloon statistics")?;
        }
        Ok(())
    }
    fn zero(&mut self, why: &str) -> Result<()> {
        let start = ns();
        if let Err(e) = patch(self.root, 0) {
            if !disconnected(&e) {
                return Err(e).context("zero target");
            }
            self.record(json!({"event":"retry","source":"zero","error":e.to_string()}))?;
            // Zero is an absolute, idempotent safety request. No positive retry.
            patch(self.root, 0).context("retrying zero target")?;
        }
        self.expected = 0;
        loop {
            self.refresh()?;
            ensure!(
                ns() - start <= WAKE * 1_000_000,
                "wake timeout, quarantining"
            );
            if self.last.target_mib == 0 && self.last.actual_mib <= TOLERANCE {
                return self.record(json!({"event":"zero","reason":why,"actual":self.last.actual_mib,"elapsed_ns":ns()-start}));
            }
            thread::sleep(Duration::from_millis(POLL))
        }
    }

    fn probe(&mut self) -> Result<Reply> {
        match self.channel.as_mut() {
            Some(channel) => channel.probe(self.root, self.hello),
            None => transport::request(self.root, Op::Probe),
        }
    }
    fn generation(&self) -> Option<u64> {
        self.channel.as_ref().map(|c| c.generation)
    }
    fn heartbeat(&mut self, start: u64) -> Result<Reply> {
        let mut result = self.probe();
        for delay in [5, 20, 80] {
            let Err(error) = &result else { break };
            if !disconnected(error) {
                break;
            }
            // A lost observation invalidates quiet time immediately. Never let
            // reconnect backoff postpone a necessary return to zero.
            self.policy.probe(ms(), None, 0, true);
            if let Decision::Restore(reason) =
                self.policy
                    .tick(ms(), self.last.target_mib, self.last.actual_mib)
            {
                self.zero(reason)?;
            }
            if ms().saturating_sub(start) + delay > 150 {
                break;
            }
            self.record(json!({"event":"retry","source":"probe","delay_ms":delay,"error":error.to_string()}))?;
            thread::sleep(Duration::from_millis(delay));
            // Probes are read-only. Each attempt receives a fresh nonce.
            result = self.probe();
        }
        result.context("guest heartbeat")
    }
    fn tick(&mut self) -> Result<()> {
        let start = ms();
        self.next_tick = start + TICK;
        if start >= self.next_probe {
            self.next_probe = start + PROBE;
            let r = self.heartbeat(start)?;
            transport::verify(
                &r,
                &self.hello.image,
                &self.hello.profile,
                self.hello.reporting,
            )?;
            ensure!(r.boot_id == self.hello.boot_id, "stale generation");
            let activity = r.activity.context("lost telemetry")?;
            ensure!(activity.oom == 0 && activity.tool_oom == 0, "guest OOM");
            self.available = r.available_kib / 1024;
            self.policy.probe(
                ms(),
                (ms() - start <= 2000).then_some(self.available),
                activity.file_kib / 1024,
                activity.busy || activity.worker.is_some(),
            );
            self.record(
                json!({"event":"probe","activity":activity,"available":self.available,
                "session":self.generation()}),
            )?;
        }
        self.refresh()?;
        let decision = self
            .policy
            .tick(ms(), self.last.target_mib, self.last.actual_mib);
        self.record(
            json!({"event":"tick","decision":format!("{decision:?}"),"actual":self.last.actual_mib,
            "target":self.last.target_mib,"available":self.available}),
        )?;
        match decision {
            Decision::Inflate(amount) => {
                self.expected = amount;
                patch(self.root, amount).context("setting positive target")?;
                self.record(json!({"event":"inflate","amount":amount}))?;
            }
            Decision::Restore(reason) => self.zero(reason)?,
            _ => ensure!(
                self.last.target_mib == self.expected,
                "unowned balloon target"
            ),
        }
        Ok(())
    }
    fn forward(&mut self, msg: Job) -> Result<Outcome> {
        let start = ns();
        let exec = matches!(msg.action, Action::Exec { .. });
        let restore = match msg.action {
            Action::Exec { .. } | Action::Worker { .. } => self.policy.arrive(),
            Action::WaitEnd { epoch } => self.policy.end(epoch),
            _ => false,
        };
        if restore {
            self.zero("arrival")?;
        }
        if exec && self.device {
            self.refresh()?;
            ensure!(
                self.last.target_mib == 0 && self.last.actual_mib <= TOLERANCE,
                "unsafe dispatch"
            );
        }
        let permit = match msg.action {
            Action::Exec {
                id,
                tool: pr_protocol::Tool::Build,
                timeout_ms,
                ..
            } if self.limit_builds => {
                let Some(permit) = admission::acquire(
                    Path::new("/run"),
                    timeout_ms,
                    self.admission_feedback.as_ref(),
                )?
                else {
                    self.record(json!({"event":"admission_timeout","action":msg.action,"received_ns":start}))?;
                    return Ok(Outcome {
                        boot_id: self.hello.boot_id.clone(),
                        id,
                        state: "busy".into(),
                        ..Default::default()
                    });
                };
                Some(permit)
            }
            _ => None,
        };
        let cpu_before = match (&self.cpu, &msg.action) {
            (
                Some(cpu),
                Action::Exec {
                    tool: pr_protocol::Tool::Build,
                    ..
                },
            ) => Some(cpu.sample()?),
            _ => None,
        };
        let dispatch = ns();
        let hello = self.hello;
        let result = if let Some(channel) = self.channel.as_mut() {
            channel.job(&hello.boot_id, msg.action.clone())
        } else {
            transport::supervised_job(
                self.root,
                &hello.boot_id,
                msg.action.clone(),
                |delay, error| {
                    self.record(json!({"event":"retry","source":"connect",
                "delay_ms":delay,"error":error.to_string()}))
                },
            )
        }
        .with_context(|| format!("forwarding {:?} to guest", msg.action))?;
        let admission =
            permit.map(|permit| permit.finish(self.admission_feedback.as_mut(), &result));
        let cpu = match (&mut self.cpu, cpu_before) {
            (Some(cpu), Some(before)) if result.state == "exited" && result.exit == Some(0) => {
                let start = ns();
                let mut event = cpu.observe(before, result.id, result.elapsed_us)?;
                event["start_ns"] = start.into();
                event["end_ns"] = ns().into();
                Some(event)
            }
            _ => None,
        };
        let now = ms();
        match msg.action {
            Action::WaitBegin { epoch } if result.state == "ok" => self.policy.begin(now, epoch),
            Action::Exec { .. } if result.state == "exited" => self.policy.exit(now),
            _ => {}
        }
        self.record(json!({"event":"command","action":msg.action,"state":result.state,"session":self.generation(),
            "received_ns":start,"dispatch_ns":dispatch,"restored":restore,"actual":self.last.actual_mib,"cpu":cpu,"admission":admission}))?;
        Ok(result)
    }
    pub fn step(&mut self) -> Result<()> {
        let mut fd = libc::pollfd {
            fd: self.listener.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one live descriptor, one writable pollfd.
        let ready = unsafe {
            libc::poll(
                &mut fd,
                1,
                self.next_tick.saturating_sub(ms()).min(25) as i32,
            )
        };
        if ready < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                return Ok(());
            }
            return Err(e.into());
        }
        if ready > 0 {
            let (mut conn, _) = self.listener.accept()?;
            let short = Some(Duration::from_millis(250));
            conn.set_read_timeout(short)?;
            conn.set_write_timeout(short)?;
            if let Ok(msg) = receive::<Job>(&mut conn) {
                let reply = if msg.version == VERSION && msg.boot_id == self.hello.boot_id {
                    self.forward(msg)?
                } else {
                    Outcome {
                        boot_id: self.hello.boot_id.clone(),
                        state: "stale".into(),
                        ..Default::default()
                    }
                };
                let _ = send(&mut conn, &reply);
            }
        }
        if ms() >= self.next_tick {
            self.tick()?;
        }
        Ok(())
    }
    pub fn quarantine(&mut self, error: &anyhow::Error) {
        let _ = self.record(json!({"event":"quarantine","session":self.generation(),
            "error":format!("{error:#}")}));
        let _ = self.stop();
    }
    pub fn shutdown(&mut self) -> Result<Reply> {
        self.stop()?;
        match self.channel.as_mut() {
            Some(channel) => channel.shutdown(),
            None => transport::request(self.root, Op::Shutdown),
        }
    }
    fn stop(&mut self) -> Result<()> {
        if self.expected > 0
            && matches!(
                self.control,
                Control::Declared | Control::Timer | Control::Adaptive | Control::Pulse
            )
        {
            self.zero("stop")?;
        }
        Ok(())
    }
}
