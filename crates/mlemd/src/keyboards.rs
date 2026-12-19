//! The keyboards: `/dev/input/event*` devices that have letter keys
//! (docs/design/input.md, "Keyboards"). They are grabbed while Mlem holds
//! the display, so that the console gets none of their keys, and let go
//! when it does not.

use std::io;

use mlem_sys::Dir;
use mlem_sys::input::{InputDevice, Key, Leds, Repeat};

use crate::log::{info, warning};

#[derive(Debug)]
pub struct Keyboard {
    /// `input/eventN`, as the uevent names it.
    pub name: String,
    pub device: InputDevice,
    /// For the poller.
    pub token: u64,
}

#[derive(Debug, Default)]
pub struct Keyboards {
    all: Vec<Keyboard>,
    grabbed: bool,
    leds: Leds,
}

impl Keyboards {
    /// Opens `input/eventN` if it is a keyboard. One that arrives while the
    /// keyboards are grabbed is grabbed at once, and gets the lights.
    pub fn add(&mut self, dev: &Dir, name: &str, token: u64) -> io::Result<Option<&Keyboard>> {
        if self.all.iter().any(|keyboard| keyboard.name == name) {
            return Ok(None);
        }
        let device = InputDevice::open(dev, name)?;
        if !device.is_keyboard()? {
            return Ok(None);
        }
        let label = device.name().unwrap_or_default();
        if self.grabbed {
            device.grab(true)?;
            let _ = device.set_leds(self.leds);
        }
        info!("keyboard {name}: {label:?}{}", if self.grabbed { ", grabbed" } else { "" });
        self.all.push(Keyboard { name: name.to_owned(), device, token });
        Ok(self.all.last())
    }

    /// Forgets it; returns its token.
    pub fn remove(&mut self, name: &str) -> Option<u64> {
        let index = self.all.iter().position(|keyboard| keyboard.name == name)?;
        let keyboard = self.all.remove(index);
        info!("keyboard {name} has gone");
        Some(keyboard.token)
    }

    pub fn by_token(&self, token: u64) -> Option<&Keyboard> {
        self.all.iter().find(|keyboard| keyboard.token == token)
    }

    /// Its keys since the last call. A keyboard that has gone is forgotten,
    /// and its token returned with the error.
    pub fn read(&mut self, token: u64) -> Result<Vec<Key>, Option<u64>> {
        let Some(keyboard) = self.all.iter().find(|keyboard| keyboard.token == token) else { return Ok(Vec::new()) };
        match keyboard.device.keys() {
            Ok(keys) => Ok(keys),
            Err(e) => {
                warning!("keyboard {}: {e}", keyboard.name);
                let name = keyboard.name.clone();
                Err(self.remove(&name))
            }
        }
    }

    /// Grabs every keyboard, or lets every one go. A keyboard that cannot be
    /// grabbed is forgotten: its keys would reach the console.
    pub fn grab(&mut self, grab: bool) -> Vec<u64> {
        self.grabbed = grab;
        let mut lost = Vec::new();
        self.all.retain(|keyboard| match keyboard.device.grab(grab) {
            Ok(()) => true,
            Err(e) => {
                warning!("keyboard {}: cannot {} it: {e}", keyboard.name, if grab { "grab" } else { "let go of" });
                lost.push(keyboard.token);
                false
            }
        });
        info!("{} {} keyboards", if grab { "grabbed" } else { "let go of" }, self.all.len());
        lost
    }

    /// The lights of the first keyboard: the console's locks.
    pub fn first_leds(&self) -> Option<Leds> {
        self.all.iter().find_map(|keyboard| keyboard.device.leds().ok())
    }

    /// The rate of the first keyboard that has one.
    pub fn repeat(&self) -> Option<Repeat> {
        self.all.iter().find_map(|keyboard| keyboard.device.repeat().ok().flatten())
    }

    /// Lights every keyboard the same: when something changed, or always
    /// with `force`.
    pub fn set_leds(&mut self, leds: Leds, force: bool) {
        if leds == self.leds && !force {
            return;
        }
        self.leds = leds;
        for keyboard in &self.all {
            let _ = keyboard.device.set_leds(leds);
        }
    }
}
