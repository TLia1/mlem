//! Signals as something to read, instead of something that interrupts:
//! `SIGTERM` from systemd, and the two that the VT sends before and after a
//! switch (docs/design/input.md, "The VT").

use std::ffi::c_int;
use std::fs::File;
use std::io::{self, Read};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, FromRawFd, OwnedFd};

/// `SIGTERM`.
pub const TERMINATE: c_int = libc::SIGTERM;
/// `SIGINT`, when `mlemd` runs by hand.
pub const INTERRUPT: c_int = libc::SIGINT;

/// The two that the VT sends its owner (`VT_PROCESS`): before switching
/// away, and after switching back. Real-time signals, so nothing else sends
/// them.
pub fn for_vt() -> (c_int, c_int) {
    (libc::SIGRTMIN(), libc::SIGRTMIN() + 1)
}

/// A `signalfd(2)` for a set of signals.
#[derive(Debug)]
pub struct Signals {
    file: File,
}

impl Signals {
    /// Blocks `signals` and opens a descriptor to read them from. Call it
    /// before starting any thread: threads inherit the blocked set.
    pub fn block(signals: &[c_int]) -> io::Result<Self> {
        let set = set_of(signals)?;
        // SAFETY: `set` is initialised, and a null old set is allowed.
        let error = unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &raw const set, std::ptr::null_mut()) };
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error));
        }
        // SAFETY: `set` is initialised; -1 asks for a new descriptor.
        let fd = crate::check(unsafe { libc::signalfd(-1, &raw const set, libc::SFD_CLOEXEC | libc::SFD_NONBLOCK) })?;
        // SAFETY: the kernel just returned `fd`, and nothing else owns it.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        Ok(Self { file: fd.into() })
    }

    /// The signals that have arrived since the last call.
    pub fn arrived(&self) -> io::Result<Vec<c_int>> {
        let mut signals = Vec::new();
        let mut info = [0; size_of::<libc::signalfd_siginfo>()];
        loop {
            match (&self.file).read(&mut info) {
                Ok(len) if len == info.len() => {
                    // `ssi_signo`, an unsigned 32-bit number, comes first.
                    let [a, b, c, d, ..] = info;
                    signals.push(c_int::try_from(u32::from_ne_bytes([a, b, c, d])).map_err(io::Error::other)?);
                }
                Ok(_) => return Ok(signals),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(signals),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
}

impl AsFd for Signals {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}

fn set_of(signals: &[c_int]) -> io::Result<libc::sigset_t> {
    let mut set = MaybeUninit::<libc::sigset_t>::uninit();
    // SAFETY: sigemptyset initialises the set it is given.
    crate::check(unsafe { libc::sigemptyset(set.as_mut_ptr()) })?;
    // SAFETY: initialised by sigemptyset just above.
    let mut set = unsafe { set.assume_init() };
    for &signal in signals {
        // SAFETY: `set` is initialised; a signal number out of range fails.
        crate::check(unsafe { libc::sigaddset(&raw mut set, signal) })?;
    }
    Ok(set)
}
