use pr_protocol::{Action, Job, Outcome, VERSION};
use std::{
    collections::VecDeque,
    fs::{self, File},
    io,
    os::{
        fd::AsRawFd,
        unix::process::{CommandExt, ExitStatusExt},
    },
    process::{Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant},
};

mod profile;
mod workspace;

const GROUP: &str = "/sys/fs/cgroup/tools";
const OUTPUT: usize = 4096;
const CACHE: usize = 32;

#[derive(Default)]
struct State {
    profiles: VecDeque<profile::Build>,
    latest: u64,
    active: Option<u64>,
    cancel: bool,
    last_epoch: u64,
    waiting: Option<u64>,
    worker: Option<std::process::Child>,
    history: VecDeque<(Action, Outcome)>,
}
static STATE: Mutex<Option<State>> = Mutex::new(None);

// The host creates a fresh ext4 snapshot. Assign only regular entries to
// the workload account, before any guest commands can run.
fn own_import(dir: &std::path::Path, depth: usize) -> io::Result<()> {
    if depth > 32 || !dir.symlink_metadata()?.is_dir() {
        return Err(io::Error::other("invalid workspace directory"));
    }
    for item in fs::read_dir(dir)? {
        let item = item?;
        let kind = item.file_type()?;
        if kind.is_dir() {
            own_import(&item.path(), depth + 1)?;
        } else if kind.is_file() {
            std::os::unix::fs::chown(item.path(), Some(1000), Some(1000))?;
        } else {
            return Err(io::Error::other("unsupported workspace entry"));
        }
    }
    std::os::unix::fs::chown(dir, Some(1000), Some(1000))
}

fn imported() -> bool {
    std::path::Path::new("/work/import").is_dir()
}

pub fn setup() -> io::Result<()> {
    if imported() {
        std::os::unix::fs::chown("/work/baseline", Some(0), Some(0))?;
        std::os::unix::fs::chown("/work/workspace-mode", Some(0), Some(0))?;
        own_import(std::path::Path::new("/work/import"), 0)?;
    }
    fs::create_dir("/work/project")?;
    std::os::unix::fs::chown("/work/project", Some(1000), Some(1000))?;
    fs::write(
        "/work/project/session",
        fs::read("/proc/sys/kernel/random/boot_id")?,
    )?;
    fs::write("/sys/fs/cgroup/cgroup.subtree_control", "+memory +pids")?;
    fs::create_dir(GROUP)?;
    fs::write(format!("{GROUP}/memory.max"), "1468006400")?;
    fs::write(format!("{GROUP}/pids.max"), "32")?;
    // OOM kills the entire invocation, including make recipes and grandchildren.
    fs::write(format!("{GROUP}/memory.oom.group"), "1")?;
    fs::create_dir(WORKER)?;
    fs::write(format!("{WORKER}/memory.max"), "33554432")?;
    fs::write(format!("{WORKER}/pids.max"), "2")?;
    *STATE.lock().unwrap() = Some(State::default());
    Ok(())
}

const WORKER: &str = "/sys/fs/cgroup/worker";
fn counter(path: &str, key: &str) -> io::Result<u64> {
    fs::read_to_string(path)?
        .lines()
        .filter_map(|l| l.split_once(' '))
        .find_map(|(k, v)| (k == key).then(|| v.parse().ok()).flatten())
        .ok_or_else(|| io::Error::other(format!("missing {key}")))
}

pub fn activity() -> io::Result<Option<pr_protocol::Activity>> {
    let guard = STATE.lock().unwrap();
    let Some(s) = guard.as_ref() else {
        return Ok(None);
    };
    let running = counter(&format!("{WORKER}/cgroup.events"), "populated")? != 0;
    if running != s.worker.is_some() {
        return Err(io::Error::other("lost worker"));
    }
    Ok(Some(pr_protocol::Activity {
        busy: s.active.is_some() || counter(&format!("{GROUP}/cgroup.events"), "populated")? != 0,
        worker: if running {
            Some(
                fs::read_to_string("/work/project/count")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0),
            )
        } else {
            None
        },
        oom: counter("/proc/vmstat", "oom_kill")?,
        tool_oom: counter(&format!("{GROUP}/memory.events"), "oom")?,
        file_kib: counter("/proc/vmstat", "nr_file_pages")? * 4,
        refaults: counter("/proc/vmstat", "workingset_refault_file")?,
    }))
}

pub fn busy() -> bool {
    STATE
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|s| s.active.is_some() || s.worker.is_some())
}

fn reply(state: &State, boot: &str, id: u64, result: &str) -> Outcome {
    Outcome {
        boot_id: boot.to_owned(),
        id,
        state: result.to_owned(),
        active: state.active,
        waiting: state.waiting,
        latest: state.latest,
        ..Outcome::default()
    }
}

pub fn dispatch(job: Job, boot: &str) -> Outcome {
    let mut guard = STATE.lock().unwrap();
    let Some(s) = guard.as_mut() else {
        return Outcome {
            state: "unsupported".into(),
            ..Default::default()
        };
    };
    if job.version != VERSION || job.boot_id != boot {
        return reply(s, boot, 0, "stale");
    }
    match job.action {
        Action::Workspace { ref request } => {
            use pr_protocol::Workspace;
            let edit = match request {
                Workspace::Edit { id, .. } => Some(*id),
                _ => None,
            };
            let id = edit.unwrap_or(0);
            if edit.is_some() {
                if let Some((key, out)) = s.history.iter().find(|(_, out)| out.id == id) {
                    return if *key == job.action {
                        out.clone()
                    } else {
                        reply(s, boot, id, "conflict")
                    };
                }
                if id <= s.latest {
                    return reply(s, boot, id, "rejected");
                }
            }
            // No guest workload may mutate the tree during a file operation.
            if s.active.is_some() || s.worker.is_some() || resources::ready().is_err() {
                return reply(s, boot, id, "busy");
            }
            if !imported() {
                return reply(s, boot, id, "unsupported");
            }
            let result = workspace::apply(request, s.latest);
            if edit.is_some() {
                s.latest = id;
                s.waiting = None;
            }
            let mut out = reply(s, boot, id, "ok");
            match result {
                Ok(data) => out.stdout = data,
                Err(e) => {
                    out.state = "rejected".into();
                    out.stderr = e.to_string();
                }
            }
            if edit.is_some() {
                if s.history.len() == CACHE {
                    s.history.pop_front();
                }
                s.history.push_back((job.action, out.clone()));
            }
            out
        }
        Action::Worker { enabled } => {
            if imported() || s.active.is_some() || enabled == s.worker.is_some() {
                return reply(s, boot, 0, "rejected");
            }
            let change = if enabled {
                command(WORKER, "Worker", 0)
                    .and_then(|mut c| c.stdout(Stdio::null()).stderr(Stdio::null()).spawn())
                    .map(|child| s.worker = Some(child))
            } else {
                let child = s.worker.as_mut().unwrap();
                child
                    .kill()
                    .and_then(|_| child.wait())
                    .map(|_| s.worker = None)
            };
            reply(s, boot, 0, if change.is_ok() { "ok" } else { "error" })
        }
        Action::Profiles { after } => {
            if !cfg!(feature = "profile-builds") {
                return reply(s, boot, 0, "unsupported");
            }
            let mut out = reply(s, boot, 0, "ok");
            out.stdout = profile::page(&s.profiles, after);
            out
        }
        Action::Status => reply(s, boot, 0, "ok"),
        Action::WaitBegin { epoch } => {
            if s.active.is_some() || epoch <= s.last_epoch {
                return reply(s, boot, 0, "rejected");
            }
            s.waiting = Some(epoch);
            s.last_epoch = epoch;
            reply(s, boot, 0, "ok")
        }
        Action::WaitEnd { epoch } => {
            if s.waiting != Some(epoch) {
                return reply(s, boot, 0, "stale");
            }
            s.waiting = None;
            reply(s, boot, 0, "ok")
        }
        Action::Cancel { id } => {
            if s.active != Some(id) {
                return reply(s, boot, id, "not_running");
            }
            s.cancel = true;
            reply(s, boot, id, "ok")
        }
        Action::Exec {
            id,
            tool,
            value,
            timeout_ms,
        } => {
            if let Some((key, out)) = s.history.iter().find(|(_, out)| out.id == id) {
                return if *key == job.action {
                    out.clone()
                } else {
                    reply(s, boot, id, "conflict")
                };
            }
            if s.active.is_some() {
                return reply(s, boot, id, "busy");
            }
            let limit = if matches!(tool, pr_protocol::Tool::Build | pr_protocol::Tool::Test) {
                pr_protocol::MAX_TOOL_MS
            } else {
                10_000
            };
            if id <= s.latest || !(1..=limit).contains(&timeout_ms) {
                return reply(s, boot, id, "rejected");
            }
            s.active = Some(id);
            s.latest = id;
            s.waiting = None;
            s.cancel = false;
            drop(guard);
            let start = Instant::now();
            let before = (!imported()
                && cfg!(feature = "profile-builds")
                && tool == pr_protocol::Tool::Build)
                .then(profile::snapshot);
            let result = execute(tool, value, Duration::from_millis(timeout_ms.into()), start);
            let mut guard = STATE.lock().unwrap();
            let s = guard.as_mut().unwrap();
            s.active = None;
            let mut out = reply(s, boot, id, "error");
            match result {
                Ok(done) => {
                    out.state = done.state;
                    out.stdout = done.stdout;
                    out.stderr = done.stderr;
                    out.signal = done.signal;
                    out.exit = done.exit;
                    out.truncated = done.truncated;
                }
                Err(e) => out.stderr = e.to_string(),
            }
            if let Some(before) = before
                && out.state == "exited"
                && out.exit == Some(0)
            {
                profile::record(&mut s.profiles, &mut out, before, start);
            } else {
                out.elapsed_us = start.elapsed().as_micros() as u64;
            }
            if s.history.len() == CACHE {
                s.history.pop_front();
            }
            s.history.push_back((job.action, out.clone()));
            out
        }
    }
}

mod resources;
use resources::{Capture, Pressure, collect, wait};

fn command(group_name: &str, tool: &str, value: u32) -> io::Result<Command> {
    let group = File::options()
        .write(true)
        .open(format!("{group_name}/cgroup.procs"))?;
    let mut cmd = Command::new("/sbin/pr-tool");
    let work = if imported() {
        "/work/import"
    } else {
        "/work/project"
    };
    cmd.current_dir(work)
        .env_clear()
        .env("PATH", "/usr/bin")
        .env("LC_ALL", "C")
        .env("TMPDIR", work)
        .args([tool.to_owned(), value.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: only direct syscalls before exec. The child moves itself into
    // the bounded group before dropping credentials. All control FDs are CLOEXEC.
    unsafe {
        cmd.pre_exec(move || {
            let files = libc::rlimit {
                rlim_cur: 256,
                rlim_max: 256,
            };
            let core = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            if libc::write(group.as_raw_fd(), c"0".as_ptr().cast(), 1) != 1
                || libc::setrlimit(libc::RLIMIT_NOFILE, &files) != 0
                || libc::setrlimit(libc::RLIMIT_CORE, &core) != 0
                || libc::setgroups(0, std::ptr::null()) != 0
                || libc::setgid(1000) != 0
                || libc::setuid(1000) != 0
                || libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(cmd)
}

fn execute(
    tool: pr_protocol::Tool,
    value: u32,
    budget: Duration,
    start: Instant,
) -> io::Result<Outcome> {
    // An interrupted cleanup must not leave the next command sharing its budget.
    resources::ready()?;
    let before = imported().then(Pressure::read).transpose()?;
    let mut child = command(GROUP, &format!("{tool:?}"), value)?.spawn()?;
    let mut stdout = Capture::default();
    let mut stderr = Capture::default();
    let state = wait(&mut child, &mut stdout, &mut stderr, start, budget);
    // Cleanup even on a pipe or wait error. Do not wait for EOF from an orphan.
    let status = collect(&mut child)?;
    let state = state?;
    stdout.finish(child.stdout.as_mut().unwrap())?;
    stderr.finish(child.stderr.as_mut().unwrap())?;
    let hint = if !status.success()
        && let Some(before) = before
    {
        before.diagnosis(Pressure::read()?)
    } else {
        ""
    };
    let (stdout, a) = stdout.text("");
    let (stderr, b) = stderr.text(hint);
    Ok(Outcome {
        state: state.into(),
        exit: status.code(),
        signal: status.signal(),
        stdout,
        stderr,
        truncated: a || b,
        ..Default::default()
    })
}
