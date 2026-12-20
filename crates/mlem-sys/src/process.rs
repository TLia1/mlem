//! What `mlemd` does to other processes: one signal, to PID 1, watching
//! the processes that ask for a passphrase, and starting the renderer.

use std::ffi::{CStr, c_char};
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};

use rustix::process::{Pid, PidfdFlags, Signal, WaitId, WaitIdOptions};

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

impl Process {
    /// Ends it. Nothing if it has ended already.
    pub fn kill(&self) -> io::Result<()> {
        match rustix::process::pidfd_send_signal(&self.fd, Signal::KILL) {
            Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// Whether it has ended: then it is gone for good. Only for a child.
    pub fn reap(&self) -> io::Result<bool> {
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG;
        Ok(rustix::process::waitid(WaitId::PidFd(self.fd.as_fd()), options)?.is_some())
    }
}

/// The descriptors that a started program finds, after 0, 1 and 2.
pub const FIRST_FD: i32 = 3;

/// Starts the program in the open file `program` with `argv`, no
/// environment, and `fds` at 3, 4 and on: nothing else of this process is
/// open in it, no signal is blocked, and it is killed when this process
/// ends. The program is found again after the switch to the real root,
/// which a path would not be (docs/design/architecture.md, "Across the
/// switch to the real root").
///
/// For a process with one thread, as `mlemd`: after `fork` the child only
/// makes calls that are safe there.
pub fn spawn(program: BorrowedFd<'_>, argv: &[&CStr], fds: &[BorrowedFd<'_>]) -> io::Result<(u32, Process)> {
    if fds.len() > 8 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // Everything that needs memory, before the fork.
    let argv: Vec<*const c_char> = argv.iter().map(|arg| arg.as_ptr()).chain([std::ptr::null()]).collect();
    let envp: [*const c_char; 1] = [std::ptr::null()];
    let raw: Vec<i32> = fds.iter().map(AsRawFd::as_raw_fd).collect();
    let program = program.as_raw_fd();
    let parent = rustix::process::getpid().as_raw_nonzero().get();
    // SAFETY: this process has one thread, so the child is a whole copy of
    // it; the child only calls what is async-signal-safe and then `execveat`
    // or `_exit`, and never returns from here.
    match unsafe { libc::fork() } {
        -1 => Err(io::Error::last_os_error()),
        // SAFETY: as above; `child` never returns.
        0 => unsafe { child(program, &raw, &argv, &envp, parent) },
        pid => {
            let process = Process::open(pid as u32);
            Ok((pid as u32, process?))
        }
    }
}

/// The child's part of [`spawn`]. Copies first, so that moving one
/// descriptor into its place does not close another that is still needed.
///
/// # Safety
///
/// Only right after `fork`, in the child. `argv` and `envp` end with a null
/// pointer.
unsafe fn child(program: i32, fds: &[i32], argv: &[*const c_char], envp: &[*const c_char], parent: i32) -> ! {
    const HIGH: i32 = 64;
    let fail = |code| {
        // SAFETY: ends the child without running anything of the parent's.
        unsafe { libc::_exit(code) }
    };
    let mut copies = [0; 8];
    for (copy, fd) in copies.iter_mut().zip(fds) {
        // SAFETY: duplicates a descriptor; the copy has no close-on-exec.
        *copy = unsafe { libc::fcntl(*fd, libc::F_DUPFD, HIGH) };
        if *copy < 0 {
            fail(126);
        }
    }
    // SAFETY: as above, with close-on-exec: the program needs no
    // descriptor of itself.
    let program = unsafe { libc::fcntl(program, libc::F_DUPFD_CLOEXEC, HIGH) };
    if program < 0 {
        fail(126);
    }
    let count = fds.len() as i32;
    for (index, copy) in copies[..fds.len()].iter().enumerate() {
        // SAFETY: puts the copy at its place; `dup2` leaves it without
        // close-on-exec.
        if unsafe { libc::dup2(*copy, FIRST_FD + index as i32) } < 0 {
            fail(126);
        }
    }
    let after = FIRST_FD + count;
    // SAFETY: puts the program's descriptor after the others, with
    // close-on-exec, in the place of whatever was there.
    if unsafe { libc::dup3(program, after, libc::O_CLOEXEC) } != after {
        fail(126);
    }
    // SAFETY: closes descriptors of this child only.
    unsafe { libc::syscall(libc::SYS_close_range, after + 1, u32::MAX, 0) };
    // SAFETY: an empty set, then that set as the mask: no signal blocked.
    let mut empty: libc::sigset_t = unsafe { std::mem::zeroed() };
    // SAFETY: `empty` is a set to be filled.
    unsafe { libc::sigemptyset(&raw mut empty) };
    // SAFETY: changes this thread's mask only.
    unsafe { libc::sigprocmask(libc::SIG_SETMASK, &raw const empty, std::ptr::null_mut()) };
    // SAFETY: asks the kernel to kill the child when the parent ends.
    unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) };
    // SAFETY: no arguments, no effect.
    if unsafe { libc::getppid() } != parent {
        fail(0);
    }
    // SAFETY: `argv` and `envp` are arrays ending in null; the path is empty
    // and `AT_EMPTY_PATH` says the descriptor is the program.
    unsafe {
        libc::syscall(libc::SYS_execveat, after, c"".as_ptr(), argv.as_ptr(), envp.as_ptr(), libc::AT_EMPTY_PATH)
    };
    fail(127)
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

    #[test]
    fn starts_a_program_from_its_descriptor_with_the_descriptors_given() {
        let shell = std::fs::File::open("/bin/sh").unwrap();
        let (mine, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        // The child says which of 3 to 9 it has, and nothing else.
        let script = c"for fd in 3 4 5 6 7 8 9; do [ -e /proc/self/fd/$fd ] && printf $fd >&3; done";
        let (_, process) = spawn(shell.as_fd(), &[c"sh", c"-c", script], &[theirs.as_fd()]).unwrap();
        drop(theirs);
        let mut said = String::new();
        std::io::Read::read_to_string(&mut &mine, &mut said).unwrap();
        // 4 is `/proc/self/fd` itself, while the shell looks into it.
        assert!(said == "3" || said == "34", "{said}");
        let poller = Poller::new().unwrap();
        poller.add(&process, 1).unwrap();
        assert_eq!(poller.wait(Some(Duration::from_secs(5))).unwrap(), [1]);
        assert!(process.reap().unwrap());
        process.kill().unwrap();
    }
}
