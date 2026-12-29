//! One bounded request and reply per vsock connection.
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io::{self, Read, Write};

pub const VERSION: u32 = 1;
pub const PORT: u32 = 5000;
pub const PROFILE: &str = "minimal-v1";
const MAX: usize = 65536;

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Hello,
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
