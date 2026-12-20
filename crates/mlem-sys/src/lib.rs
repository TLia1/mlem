//! The system calls of `mlemd` and the renderer: KMS, evdev, uevents, VTs, Plymouth's socket,
//! `efivarfs`, memory files, signals and `mlock`, the socket between the
//! two, and the renderer's sandbox.
//!
//! The one crate with `unsafe` code. Each block carries a `// SAFETY:`
//! comment (docs/development/README.md, "Build rules").
//!
//! Nothing here opens an absolute path except [`Dir::open`], which `mlemd`
//! calls at its start for `/dev`, `/sys`, `/run` and `/proc`: everything
//! else is opened relative to those, so that it is found again after the
//! switch to the real root (docs/design/architecture.md, "Across the switch
//! to the real root").

pub mod channel;
pub mod clock;
pub mod dir;
pub mod efivar;
pub mod filter;
pub mod inotify;
pub mod input;
pub mod kms;
pub mod memory;
pub mod notify;
pub mod poller;
pub mod process;
pub mod sandbox;
pub mod shared;
pub mod signals;
pub mod socket;
pub mod uevent;
pub mod vt;

pub use dir::Dir;
pub use drm;

use std::ffi::c_int;
use std::io;

/// A libc call's result as `io::Result`.
fn check(result: c_int) -> io::Result<c_int> {
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(result) }
}

/// Tests that change the working directory take turns: it is the whole process's.
#[cfg(test)]
static WORKING_DIRECTORY: std::sync::Mutex<()> = std::sync::Mutex::new(());
