//! Keyboards, read straight from evdev (docs/design/input.md, "Keyboards"):
//! no libinput, no udev database.

use std::ffi::c_uint;
use std::fs::File;
use std::io;
use std::mem::offset_of;
use std::os::fd::{AsFd, BorrowedFd};

use rustix::io::Errno;
use rustix::ioctl::{IntegerSetter, Opcode, Updater, ioctl, opcode};

use crate::dir::{Access, Dir};

// linux/input-event-codes.h
const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_LED: u16 = 0x11;
const LED_NUML: u16 = 0;
const LED_CAPSL: u16 = 1;
const LED_SCROLLL: u16 = 2;
/// `KEY_Q` to `KEY_P`, `KEY_A` to `KEY_L`, `KEY_Z` to `KEY_M`: the letters.
const LETTERS: [std::ops::RangeInclusive<u16>; 3] = [16..=25, 30..=38, 44..=50];
/// `KEY_MAX` is 0x2ff: a bit for each key.
const KEY_BYTES: usize = 0x300 / 8;

// linux/input.h
const EVIOCGNAME: Opcode = opcode::read::<[u8; 256]>(b'E', 0x06);
const EVIOCGREP: Opcode = opcode::read::<[c_uint; 2]>(b'E', 0x03);
const EVIOCGKEY: Opcode = opcode::read::<[u8; KEY_BYTES]>(b'E', 0x18);
const EVIOCGLED: Opcode = opcode::read::<[u8; 8]>(b'E', 0x19);
const EVIOCGBIT_KEY: Opcode = opcode::read::<[u8; KEY_BYTES]>(b'E', 0x20 + EV_KEY as u8);
const EVIOCGRAB: Opcode = opcode::write::<libc::c_int>(b'E', 0x90);

/// `struct input_event`, as this machine lays it out.
const EVENT: usize = size_of::<libc::input_event>();

/// An event device.
#[derive(Debug)]
pub struct InputDevice {
    file: File,
}

/// A key that went down, came up, or is held (the kernel's own repeat,
/// which `mlemd` does not use: it has a timer of its own).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    /// The kernel's number, such as 30 for `KEY_A`.
    pub code: u16,
    pub state: KeyState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyState {
    Up,
    Down,
    Repeated,
}

/// The lights of a keyboard.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Leds {
    pub num_lock: bool,
    pub caps_lock: bool,
    pub scroll_lock: bool,
}

/// The kernel's rate of repeat for a key that is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Repeat {
    /// Before the first repeat, in milliseconds.
    pub delay: u32,
    /// Between two, in milliseconds.
    pub period: u32,
}

impl InputDevice {
    /// Opens `input/eventN` under `/dev`, to read and to set its lights.
    pub fn open(dev: &Dir, name: &str) -> io::Result<Self> {
        Ok(Self { file: dev.file(name, Access::ReadWrite)? })
    }

    /// What the device calls itself, such as `QEMU Virtio Keyboard`.
    pub fn name(&self) -> io::Result<String> {
        let mut name = [0u8; 256];
        // SAFETY: EVIOCGNAME(256) writes at most 256 bytes into the buffer.
        let updater = unsafe { Updater::<EVIOCGNAME, [u8; 256]>::new(&mut name) };
        // SAFETY: the file is an event device, for which EVIOCGNAME is defined.
        unsafe { ioctl(&self.file, updater) }?;
        let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
        Ok(String::from_utf8_lossy(&name[..end]).into_owned())
    }

    /// A keyboard has letters. Mice, power buttons and the lid have none.
    pub fn is_keyboard(&self) -> io::Result<bool> {
        let keys = self.key_bits(EvBits::Supported)?;
        Ok(LETTERS.iter().flat_map(Clone::clone).all(|code| has_bit(&keys, code)))
    }

    /// The keys that are down now.
    pub fn keys_down(&self) -> io::Result<Vec<u16>> {
        let keys = self.key_bits(EvBits::Down)?;
        Ok((0..(KEY_BYTES * 8) as u16).filter(|&code| has_bit(&keys, code)).collect())
    }

    /// While grabbed, nobody else gets its keys: not the kernel's console,
    /// where a passphrase must never land. The grab ends with the process.
    pub fn grab(&self, grab: bool) -> io::Result<()> {
        // SAFETY: EVIOCGRAB takes its argument as a value, not a pointer.
        let setter = unsafe { IntegerSetter::<EVIOCGRAB>::new_usize(usize::from(grab)) };
        // SAFETY: the file is an event device, for which EVIOCGRAB is defined.
        match unsafe { ioctl(&self.file, setter) } {
            Ok(()) => Ok(()),
            // Not grabbed by this descriptor, when letting go.
            Err(Errno::INVAL) if !grab => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// The keys since the last call. Fails with `NotFound` once the device
    /// is gone.
    pub fn keys(&self) -> io::Result<Vec<Key>> {
        let mut keys = Vec::new();
        let mut buffer = [0u8; EVENT * 64];
        loop {
            let read = match rustix::io::read(&self.file, &mut buffer) {
                Ok(read) => read,
                Err(Errno::AGAIN) => return Ok(keys),
                Err(Errno::INTR) => continue,
                Err(Errno::NODEV) => return Err(io::Error::new(io::ErrorKind::NotFound, "the device is gone")),
                Err(e) => return Err(e.into()),
            };
            if read == 0 {
                return Ok(keys);
            }
            for event in buffer[..read].as_chunks::<EVENT>().0 {
                let (kind, code, value) = parse(event);
                if kind != EV_KEY {
                    continue;
                }
                let state = match value {
                    0 => KeyState::Up,
                    1 => KeyState::Down,
                    _ => KeyState::Repeated,
                };
                keys.push(Key { code, state });
            }
        }
    }

    /// Sets the lights. The device keeps them until somebody else sets them.
    pub fn set_leds(&self, leds: Leds) -> io::Result<()> {
        let mut events = Vec::with_capacity(EVENT * 4);
        for (code, on) in [(LED_NUML, leds.num_lock), (LED_CAPSL, leds.caps_lock), (LED_SCROLLL, leds.scroll_lock)] {
            events.extend_from_slice(&event(EV_LED, code, i32::from(on)));
        }
        events.extend_from_slice(&event(EV_SYN, 0, 0));
        let written = rustix::io::write(&self.file, &events)?;
        if written != events.len() {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "the lights were set only in part"));
        }
        Ok(())
    }

    /// The lights as the device has them.
    pub fn leds(&self) -> io::Result<Leds> {
        let mut bits = [0u8; 8];
        // SAFETY: EVIOCGLED(8) writes at most 8 bytes into the buffer.
        let updater = unsafe { Updater::<EVIOCGLED, [u8; 8]>::new(&mut bits) };
        // SAFETY: the file is an event device, for which EVIOCGLED is defined.
        unsafe { ioctl(&self.file, updater) }?;
        Ok(Leds {
            num_lock: has_bit(&bits, LED_NUML),
            caps_lock: has_bit(&bits, LED_CAPSL),
            scroll_lock: has_bit(&bits, LED_SCROLLL),
        })
    }

    /// The kernel's rate of repeat for this device, if it repeats at all.
    pub fn repeat(&self) -> io::Result<Option<Repeat>> {
        let mut rate: [c_uint; 2] = [0; 2];
        // SAFETY: EVIOCGREP writes two unsigned ints.
        let updater = unsafe { Updater::<EVIOCGREP, [c_uint; 2]>::new(&mut rate) };
        // SAFETY: the file is an event device, for which EVIOCGREP is defined.
        match unsafe { ioctl(&self.file, updater) } {
            Ok(()) => Ok(Some(Repeat { delay: rate[0], period: rate[1] }).filter(|rate| rate.period > 0)),
            // A device without EV_REP.
            Err(Errno::INVAL) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn key_bits(&self, which: EvBits) -> io::Result<[u8; KEY_BYTES]> {
        let mut bits = [0u8; KEY_BYTES];
        match which {
            EvBits::Supported => {
                // SAFETY: EVIOCGBIT(EV_KEY, KEY_BYTES) writes at most KEY_BYTES bytes.
                let updater = unsafe { Updater::<EVIOCGBIT_KEY, [u8; KEY_BYTES]>::new(&mut bits) };
                // SAFETY: the file is an event device, for which EVIOCGBIT is defined.
                unsafe { ioctl(&self.file, updater) }?;
            }
            EvBits::Down => {
                // SAFETY: EVIOCGKEY(KEY_BYTES) writes at most KEY_BYTES bytes.
                let updater = unsafe { Updater::<EVIOCGKEY, [u8; KEY_BYTES]>::new(&mut bits) };
                // SAFETY: the file is an event device, for which EVIOCGKEY is defined.
                unsafe { ioctl(&self.file, updater) }?;
            }
        }
        Ok(bits)
    }
}

impl AsFd for InputDevice {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}

enum EvBits {
    Supported,
    Down,
}

fn has_bit(bits: &[u8], bit: u16) -> bool {
    bits.get(usize::from(bit / 8)).is_some_and(|byte| byte & (1 << (bit % 8)) != 0)
}

/// Type, code and value of one `struct input_event`.
fn parse(event: &[u8]) -> (u16, u16, i32) {
    let u16_at = |at: usize| u16::from_ne_bytes([event[at], event[at + 1]]);
    let value = offset_of!(libc::input_event, value);
    let value = i32::from_ne_bytes([event[value], event[value + 1], event[value + 2], event[value + 3]]);
    (u16_at(offset_of!(libc::input_event, type_)), u16_at(offset_of!(libc::input_event, code)), value)
}

/// One `struct input_event` to write. The kernel fills in the time.
fn event(kind: u16, code: u16, value: i32) -> [u8; EVENT] {
    let mut bytes = [0u8; EVENT];
    let at = offset_of!(libc::input_event, type_);
    bytes[at..at + 2].copy_from_slice(&kind.to_ne_bytes());
    let at = offset_of!(libc::input_event, code);
    bytes[at..at + 2].copy_from_slice(&code.to_ne_bytes());
    let at = offset_of!(libc::input_event, value);
    bytes[at..at + 4].copy_from_slice(&value.to_ne_bytes());
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_have_the_kernels_layout() {
        let bytes = event(EV_LED, LED_CAPSL, 1);
        assert_eq!(parse(&bytes), (EV_LED, LED_CAPSL, 1));
        if cfg!(target_pointer_width = "64") {
            assert_eq!(EVENT, 24);
            assert_eq!(&bytes[16..], &[0x11, 0, 1, 0, 1, 0, 0, 0]);
        }
    }

    #[test]
    fn bits_are_counted_from_the_lowest() {
        let bits = [0b0000_0010, 0b1000_0000];
        assert!(has_bit(&bits, 1) && has_bit(&bits, 15));
        assert!(!has_bit(&bits, 0) && !has_bit(&bits, 16));
    }
}
