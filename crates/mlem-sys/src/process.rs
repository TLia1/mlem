//! What `mlemd` does to other processes: one signal, to PID 1, and
//! watching the processes that ask for a passphrase.

use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use rustix::process::{Pid, PidfdFlags, Signal};

/// What the kernel does for Ctrl+Alt+Delete when the keyboard is not
/// grabbed and systemd has turned the kernel's own reboot off: `SIGINT` to
/// PID 1, which starts `ctrl-alt-del.target` (docs/design/input.md, "Keys").
pub fn ctrl_alt_delete() -> io::Result<()> {
    Ok(rustix::process::kill_process(Pid::INIT, Signal::INT)?)
}

/// A process to be told about when it ends: its descriptor (a pidfd)
/// becomes readable then. Opened while the process waits for an answer, so
/// its PID cannot have been reused yet.
#[derive(Debug)]
pub struct Process {
    fd: OwnedFd,
}

impl Process {
    pub fn open(pid: u32) -> io::Result<Self> {
        let pid = i32::try_from(pid).ok().and_then(Pid::from_raw).ok_or(io::ErrorKind::InvalidInput)?;
        Ok(Self { fd: rustix::process::pidfd_open(pid, PidfdFlags::empty())? })
    }
}

impl AsFd for Process {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::poller::Poller;

    #[test]
    fn tells_when_a_process_ends() {
        let mut child = std::process::Command::new("sleep").arg("0.2").spawn().unwrap();
        let process = Process::open(child.id()).unwrap();
        let poller = Poller::new().unwrap();
        poller.add(&process, 7).unwrap();
        assert_eq!(poller.wait(Some(Duration::ZERO)).unwrap(), Vec::<u64>::new());
        assert_eq!(poller.wait(Some(Duration::from_secs(5))).unwrap(), [7]);
        child.wait().unwrap();
        assert!(Process::open(0).is_err());
    }
}
