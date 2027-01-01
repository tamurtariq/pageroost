//! One bounded request and reply at a time. Only Session opts into reuse.
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io::{self, Read, Write};

pub const VERSION: u32 = 1;
pub const PORT: u32 = 5000;
pub const PROFILE: &str = "minimal-v1";
pub const CODING: &str = "offline-coding-v1";
const MAX: usize = 65536;
pub const MAX_TOOL_MS: u32 = 120_000;

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Clone)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Workspace {
    List {
        baseline: bool,
        offset: usize,
        latest: Option<u64>,
    },
    Read {
        baseline: bool,
        path: String,
        offset: u64,
        latest: Option<u64>,
    },
    Edit {
        id: u64,
        path: String,
        expected: String,
        change: Change,
    },
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Clone)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Write(String),
    Delete,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    Edit,
    Search,
    Cache,
    Build,
    Test,
    Verify,
    Burst,
    Hold,
    Flood,
    Sleep,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Clone)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Workspace {
        request: Workspace,
    },
    Exec {
        id: u64,
        tool: Tool,
        value: u32,
        timeout_ms: u32,
    },
    Cancel {
        id: u64,
    },
    WaitBegin {
        epoch: u64,
    },
    WaitEnd {
        epoch: u64,
    },
    Status,
    Profiles {
        after: u64,
    },
    Worker {
        enabled: bool,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub version: u32,
    pub boot_id: String,
    pub action: Action,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum Wire {
    Control(Request),
    Work(Job),
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Outcome {
    pub boot_id: String,
    pub id: u64,
    pub state: String,
    pub exit: Option<i32>,
    pub signal: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
    pub elapsed_us: u64,
    pub active: Option<u64>,
    pub waiting: Option<u64>,
    pub latest: u64,
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Hello,
    Session,
    Probe,
    Shutdown,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub version: u32,
    pub op: Op,
    pub nonce: u64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    pub version: u32,
    pub op: Op,
    pub nonce: u64,
    pub pid: u32,
    pub profile: String,
    pub image: String,
    pub kernel: String,
    pub boot_id: String,
    pub available_kib: u64,
    pub root_readonly: bool,
    pub work_writable: bool,
    pub reporting: bool,
    pub memory_controller: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<Activity>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Activity {
    pub busy: bool,
    pub worker: Option<u64>,
    pub oom: u64,
    pub tool_oom: u64,
    pub file_kib: u64,
    pub refaults: u64,
}

pub fn receive<T: DeserializeOwned>(input: &mut impl Read) -> io::Result<T> {
    let mut prefix = [0; 4];
    input.read_exact(&mut prefix)?;
    let len = u32::from_be_bytes(prefix) as usize;
    if !(1..=MAX).contains(&len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid frame size",
        ));
    }
    let mut bytes = vec![0; len];
    input.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}
pub fn send(output: &mut impl Write, msg: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(msg)?;
    if bytes.len() > MAX {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversized message",
        ));
    }
    output.write_all(&(bytes.len() as u32).to_be_bytes())?;
    output.write_all(&bytes)?;
    output.flush()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn framing() {
        let mut data = vec![];
        send(
            &mut data,
            &Request {
                version: VERSION,
                op: Op::Probe,
                nonce: 42,
            },
        )
        .unwrap();
        let r: Request = receive(&mut data.as_slice()).unwrap();
        assert_eq!((r.nonce, r.op), (42, Op::Probe));
        for b in [&data[..data.len() - 1], &[0, 1, 0, 1], &[0, 0, 0, 0]] {
            assert!(receive::<Request>(&mut &*b).is_err());
        }
    }
}
