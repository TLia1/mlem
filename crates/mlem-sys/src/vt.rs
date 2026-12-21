//! Virtual terminals: who draws, and who is asked before a switch
//! (docs/design/input.md, "The VT", and docs/design/handoff.md, "Rules", 5).
//!
//! Mlem puts the VT in front in graphics mode, so that nothing the console
//! writes is seen, and in `VT_PROCESS` mode, so that it is asked before a
//! switch away. The keyboard's mode is never touched (rule 6).

use std::ffi::{c_int, c_ulong};
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};

use crate::dir::{Access, Dir};

// linux/vt.h and linux/kd.h. They have had these values since the beginning.
const VT_SETMODE: c_ulong = 0x5602;
const VT_GETSTATE: c_ulong = 0x5603;
const VT_RELDISP: c_ulong = 0x5605;
const VT_ACTIVATE: c_ulong = 0x5606;
const VT_WAITACTIVE: c_ulong = 0x5607;
const KDSETMODE: c_ulong = 0x4B3A;
const KDGETMODE: c_ulong = 0x4B3B;

const VT_AUTO: u8 = 0;
const VT_PROCESS: u8 = 1;
const VT_ACKACQ: c_int = 2;
const KD_TEXT: c_int = 0;
const KD_GRAPHICS: c_int = 1;

/// `struct vt_mode`.
#[repr(C)]
struct VtMode {
    mode: u8,
    waitv: u8,
    relsig: i16,
    acqsig: i16,
    frsig: i16,
}

/// `struct vt_stat`.
#[repr(C)]
#[derive(Default)]
struct VtStat {
    v_active: u16,
    v_signal: u16,
    v_state: u16,
}

/// What a VT shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    /// The kernel's text console.
    Text,
    /// Nothing from the kernel: a program draws.
    Graphics,
}

/// An open virtual terminal.
#[derive(Debug)]
pub struct Vt {
    file: File,
    number: u32,
}

impl Vt {
    /// The VT in front, from `/sys/class/tty/tty0/active`, opened under `/dev`.
    pub fn in_front(dev: &Dir, sys: &Dir) -> io::Result<Self> {
        let active = sys.read("class/tty/tty0/active", 64)?;
        let number = parse_active(&active).ok_or_else(|| {
            let name = String::from_utf8_lossy(&active);
            io::Error::new(io::ErrorKind::InvalidData, format!("the VT in front is {:?}", name.trim()))
        })?;
        Self::open(dev, number)
    }

    /// Opens `ttyN` under `/dev`, without making it the controlling terminal.
    pub fn open(dev: &Dir, number: u32) -> io::Result<Self> {
        Ok(Self { file: dev.file(&format!("tty{number}"), Access::ReadWrite)?, number })
    }

    /// The first VT from `from` to 15 that nobody has open, and the one in
    /// front, from `/dev/tty0` (`mlem try`). The kernel tells only of the
    /// first 15.
    pub fn free(dev: &Dir, from: u32) -> io::Result<(u32, u32)> {
        let console = dev.file("tty0", Access::ReadWrite)?;
        let mut stat = VtStat::default();
        // SAFETY: VT_GETSTATE writes one `struct vt_stat`, whose layout `VtStat` has.
        crate::check(unsafe { libc::ioctl(console.as_raw_fd(), VT_GETSTATE, &raw mut stat) })?;
        let free = (from.max(1)..16).find(|&number| stat.v_state & (1 << number) == 0);
        let free = free.ok_or_else(|| io::Error::other(format!("every VT from {from} to 15 is in use")))?;
        Ok((free, u32::from(stat.v_active)))
    }

    /// Waits until this VT is in front.
    pub fn wait_active(&self) -> io::Result<()> {
        let number = c_int::try_from(self.number).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        self.integer_ioctl(VT_WAITACTIVE, number)
    }

    /// The N of `/dev/ttyN`.
    pub fn number(&self) -> u32 {
        self.number
    }

    pub fn set_display(&self, display: Display) -> io::Result<()> {
        let mode = match display {
            Display::Text => KD_TEXT,
            Display::Graphics => KD_GRAPHICS,
        };
        self.integer_ioctl(KDSETMODE, mode)
    }

    /// Gives the VT back to the console: switches as the kernel does them
    /// (`VT_AUTO`), and text mode, with the console's picture on screen.
    ///
    /// `KD_TEXT` alone is not enough. fbcon puts its own framebuffer back,
    /// and redraws, only when the VT leaves graphics mode while the screen
    /// is blanked for it; fbcon taking the console over (its deferred
    /// takeover, at the first text written) ends that blank, so a VT that
    /// went into graphics mode before stays black *(VM)*. Text, graphics
    /// and text again always ends in that redraw.
    pub fn give_back(&self) -> io::Result<()> {
        self.set_switching(None)?;
        self.set_display(Display::Text)?;
        self.set_display(Display::Graphics)?;
        self.set_display(Display::Text)
    }

    pub fn display(&self) -> io::Result<Display> {
        let mut mode: c_int = KD_TEXT;
        // SAFETY: KDGETMODE writes one int, which `mode` has room for.
        crate::check(unsafe { libc::ioctl(self.file.as_raw_fd(), KDGETMODE, &raw mut mode) })?;
        Ok(if mode == KD_TEXT { Display::Text } else { Display::Graphics })
    }

    /// `VT_PROCESS`: the kernel sends `release` before switching away and
    /// waits for [`Self::release`]; after switching back it sends `acquire`,
    /// answered with [`Self::acquire`]. `None` gives the decision back to
    /// the kernel (`VT_AUTO`).
    pub fn set_switching(&self, signals: Option<(c_int, c_int)>) -> io::Result<()> {
        let signal = |n: c_int| i16::try_from(n).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput));
        let mode = match signals {
            None => VtMode { mode: VT_AUTO, waitv: 0, relsig: 0, acqsig: 0, frsig: 0 },
            Some((release, acquire)) => {
                VtMode { mode: VT_PROCESS, waitv: 0, relsig: signal(release)?, acqsig: signal(acquire)?, frsig: 0 }
            }
        };
        // SAFETY: VT_SETMODE reads one `struct vt_mode`, whose layout `VtMode` has.
        crate::check(unsafe { libc::ioctl(self.file.as_raw_fd(), VT_SETMODE, &raw const mode) })?;
        Ok(())
    }

    /// Answers `release`: the switch away goes ahead.
    pub fn release(&self) -> io::Result<()> {
        self.integer_ioctl(VT_RELDISP, 1)
    }

    /// Answers `acquire`.
    pub fn acquire(&self) -> io::Result<()> {
        self.integer_ioctl(VT_RELDISP, VT_ACKACQ)
    }

    /// Asks the kernel to bring another VT to the front.
    pub fn activate(&self, target: u32) -> io::Result<()> {
        let target = c_int::try_from(target).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        self.integer_ioctl(VT_ACTIVATE, target)
    }

    fn integer_ioctl(&self, request: c_ulong, value: c_int) -> io::Result<()> {
        // SAFETY: this is private, and only called with requests that take a
        // number, so the kernel follows no pointer.
        crate::check(unsafe { libc::ioctl(self.file.as_raw_fd(), request, c_ulong::from(value.cast_unsigned())) })?;
        Ok(())
    }
}

impl AsFd for Vt {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}

/// The number in `tty2\n`.
fn parse_active(text: &[u8]) -> Option<u32> {
    std::str::from_utf8(text).ok()?.trim_end().strip_prefix("tty")?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vt_mode_has_the_kernels_layout() {
        assert_eq!(size_of::<VtMode>(), 8);
        assert_eq!(std::mem::offset_of!(VtMode, relsig), 2);
        assert_eq!(std::mem::offset_of!(VtMode, acqsig), 4);
    }

    #[test]
    fn reads_the_active_vt() {
        assert_eq!(parse_active(b"tty2\n"), Some(2));
        assert_eq!(parse_active(b"tty63\n"), Some(63));
        assert_eq!(parse_active(b"ttyS0\n"), None);
        assert_eq!(parse_active(b""), None);
    }
}
