//! Wake a parked supervisor on request creation. The durable marker remains
//! authoritative, so missing notifications only postpone the next check.
use std::{
    ffi::CString,
    fs::File,
    io::{self, Read},
    os::fd::{AsRawFd, FromRawFd},
    os::unix::ffi::OsStrExt,
    path::Path,
};

pub(super) struct Watch(File);

impl Watch {
    pub(super) fn open(base: &Path) -> io::Result<Self> {
        let path = CString::new(base.as_os_str().as_bytes())?;
        // SAFETY: own a new descriptor, pass a live NUL-terminated directory
        // name and close the descriptor (including its watch) on every exit.
        unsafe {
            let fd = libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC);
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            let file = File::from_raw_fd(fd);
            if libc::inotify_add_watch(fd, path.as_ptr(), libc::IN_CREATE) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(file))
        }
    }

    pub(super) fn wait(&mut self, base: &Path) -> io::Result<()> {
        // The watch is installed before checking, including on reattachment.
        if base.join(super::REQUEST).try_exists()? || base.join("stopping").try_exists()? {
            return Ok(());
        }
        let mut fd = libc::pollfd {
            fd: self.0.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: fd describes one live, nonblocking inotify file.
        let n = unsafe { libc::poll(&mut fd, 1, 250) };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        if n > 0 {
            let _ = self.0.read(&mut [0u8; 4096])?;
        }
        Ok(())
    }
}
