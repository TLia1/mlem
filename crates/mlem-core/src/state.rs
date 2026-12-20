//! What Mlem learns at each boot and keeps for the next ones
//! (docs/design/configuration.md, "State"): when each unit was reached,
//! with the time spent waiting for a passphrase left out, and the outputs
//! there were.
//!
//! `mlemd` writes the boot to `/run/mlem/boot.toml` when it ends. `mlem save`
//! adds that to `/var/lib/mlem/state.toml`, which keeps the last five, and
//! `mlem bundle` puts the state into the initramfs, where `mlemd` reads it
//! for [`crate::progress`].
//!
//! ```toml
//! version = 1
//!
//! [[boots]]
//! theme = "default"
//! waiting_ms = 4210
//! end_ms = 6120
//!
//! [boots.units]
//! "systemd-udevd.service" = 812
//! "sysroot.mount" = 2140
//!
//! [[outputs]]
//! connector = "eDP-1"
//! mode = [2560, 1600]
//! ```
//!
//! `boot.toml` is the same, with one boot.

use std::fmt::Write;

use toml::de::{DeTable, DeValue};

use crate::config::quoted;

/// The version of both files.
pub const VERSION: u32 = 1;

/// The file `mlem save` keeps, in `/var/lib/mlem`.
pub const FILE: &str = "state.toml";

/// The file `mlemd` leaves for `mlem save`, in `/run/mlem`.
pub const BOOT_FILE: &str = "boot.toml";

/// How many boots are kept, the newest first.
pub const KEPT_BOOTS: usize = 5;

/// How many outputs are kept, the last seen first.
pub const KEPT_OUTPUTS: usize = 8;

/// The most units a boot notes: a boot of a desktop has about 150.
pub const MAX_UNITS: usize = 1024;

/// One boot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Boot {
    /// The theme that was shown: progress compares boots of one theme.
    pub theme: String,
    /// Spent with a prompt open, or with progress paused: left out of the
    /// times below.
    pub waiting_ms: u64,
    /// When the boot ended, at the display manager's `deactivate` or at
    /// `quit`, in ms on `CLOCK_MONOTONIC` without the waiting.
    pub end_ms: u64,
    /// When PID 1 said each unit had started, in the same ms, the first
    /// time it said so.
    pub units: Vec<(String, u64)>,
}

/// An output of the last boots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub connector: String,
    pub mode: (u32, u32),
}

/// Both files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct State {
    /// The newest first.
    pub boots: Vec<Boot>,
    pub outputs: Vec<Seen>,
}

impl State {
    /// Reads either file. What is not as this module writes it is an error:
    /// the caller treats the file as empty.
    pub fn read(text: &str) -> Result<Self, String> {
        let (table, errors) = DeTable::parse_recoverable(text);
        if let Some(error) = errors.first() {
            return Err(error.message().lines().collect::<Vec<_>>().join(", "));
        }
        let table = table.get_ref();
        match table.get("version").map(|value| value.get_ref()) {
            Some(DeValue::Integer(number)) if number.as_str() == VERSION.to_string() => {}
            _ => return Err(format!("it is not version {VERSION}")),
        }
        let mut state = Self::default();
        for boot in tables(table, "boots") {
            let theme = match boot.get("theme").map(|value| value.get_ref()) {
                Some(DeValue::String(theme)) => theme.to_string(),
                _ => return Err("a boot without its theme".to_owned()),
            };
            let mut units = Vec::new();
            if let Some(DeValue::Table(table)) = boot.get("units").map(|value| value.get_ref()) {
                for (name, at) in table.iter().take(MAX_UNITS) {
                    let at = number(at.get_ref()).ok_or_else(|| format!("units.{}: not a number", name.get_ref()))?;
                    units.push((name.get_ref().to_string(), at));
                }
            }
            units.sort_by_key(|(_, at)| *at);
            let field = |name: &str| boot.get(name).and_then(|value| number(value.get_ref()));
            let (Some(waiting_ms), Some(end_ms)) = (field("waiting_ms"), field("end_ms")) else {
                return Err("a boot without waiting_ms or end_ms".to_owned());
            };
            state.boots.push(Boot { theme, waiting_ms, end_ms, units });
        }
        for output in tables(table, "outputs") {
            let connector = match output.get("connector").map(|value| value.get_ref()) {
                Some(DeValue::String(connector)) => connector.to_string(),
                _ => return Err("an output without its connector".to_owned()),
            };
            let mode = match output.get("mode").map(|value| value.get_ref()) {
                Some(DeValue::Array(mode)) => {
                    let numbers: Vec<Option<u64>> = mode.iter().map(|side| number(side.get_ref())).collect();
                    match numbers.as_slice() {
                        [Some(width), Some(height)] => Some((*width, *height)),
                        _ => None,
                    }
                }
                _ => None,
            };
            let Some((width, height)) = mode else { return Err(format!("{connector}: no mode")) };
            let (Ok(width), Ok(height)) = (u32::try_from(width), u32::try_from(height)) else {
                return Err(format!("{connector}: no mode"));
            };
            let mode = (width, height);
            state.outputs.push(Seen { connector, mode });
        }
        state.boots.truncate(KEPT_BOOTS);
        state.outputs.truncate(KEPT_OUTPUTS);
        Ok(state)
    }

    /// The file, as [`Self::read`] reads it.
    pub fn to_toml(&self, comment: &str) -> String {
        let mut text = String::new();
        for line in comment.lines() {
            let _ = writeln!(text, "# {line}");
        }
        let _ = writeln!(text, "version = {VERSION}");
        for boot in &self.boots {
            let _ = write!(
                text,
                "\n[[boots]]\ntheme = {}\nwaiting_ms = {}\nend_ms = {}\n",
                quoted(&boot.theme),
                boot.waiting_ms,
                boot.end_ms
            );
            if !boot.units.is_empty() {
                text.push_str("\n[boots.units]\n");
                for (name, at) in &boot.units {
                    let _ = writeln!(text, "{} = {at}", quoted(name));
                }
            }
        }
        for output in &self.outputs {
            let (width, height) = output.mode;
            let _ =
                write!(text, "\n[[outputs]]\nconnector = {}\nmode = [{width}, {height}]\n", quoted(&output.connector));
        }
        text
    }

    /// Adds what a newer file says: its boots before these, and its outputs
    /// before these, each connector once. The oldest go beyond the limits.
    pub fn add(&mut self, newer: Self) {
        let older = std::mem::take(&mut self.boots);
        self.boots = newer.boots.into_iter().chain(older).take(KEPT_BOOTS).collect();
        let older = std::mem::take(&mut self.outputs);
        for output in newer.outputs.into_iter().chain(older) {
            if !self.outputs.iter().any(|kept| kept.connector == output.connector) {
                self.outputs.push(output);
            }
        }
        self.outputs.truncate(KEPT_OUTPUTS);
    }
}

/// The tables of an array of tables.
fn tables<'a, 'i>(table: &'a DeTable<'i>, name: &str) -> Vec<&'a DeTable<'i>> {
    match table.get(name).map(|value| value.get_ref()) {
        Some(DeValue::Array(items)) => items
            .iter()
            .filter_map(|item| match item.get_ref() {
                DeValue::Table(table) => Some(table),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// A whole number that is not negative.
fn number(value: &DeValue<'_>) -> Option<u64> {
    match value {
        DeValue::Integer(number) if number.radix() == 10 => number.as_str().replace('_', "").parse().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boot(theme: &str, end_ms: u64) -> Boot {
        Boot {
            theme: theme.to_owned(),
            waiting_ms: 4210,
            end_ms,
            units: vec![("systemd-udevd.service".to_owned(), 812), ("sysroot.mount".to_owned(), 2140)],
        }
    }

    #[test]
    fn what_is_written_is_read() {
        let state = State {
            boots: vec![boot("default", 6120), Boot { units: Vec::new(), ..boot("rise", 7000) }],
            outputs: vec![Seen { connector: "eDP-1".to_owned(), mode: (2560, 1600) }],
        };
        let text = state.to_toml("Written by mlem save.");
        assert!(text.starts_with("# Written by mlem save.\nversion = 1\n"), "{text}");
        assert!(text.contains("[boots.units]\n\"systemd-udevd.service\" = 812\n"), "{text}");
        assert_eq!(State::read(&text), Ok(state));
    }

    #[test]
    fn a_file_of_another_kind_is_refused() {
        assert!(State::read("version = 2\n").is_err());
        assert!(State::read("version = 1\n[[boots]]\ntheme = \"x\"\n").is_err());
        assert!(State::read("[[boots\n").is_err());
        assert_eq!(State::read("version = 1\n"), Ok(State::default()));
    }

    #[test]
    fn the_newest_come_first_and_the_oldest_go() {
        let mut state = State::default();
        for end_ms in 1..=7 {
            let output = Seen { connector: format!("DP-{}", end_ms % 3), mode: (end_ms as u32, 1) };
            state.add(State { boots: vec![boot("default", end_ms)], outputs: vec![output] });
        }
        let ends: Vec<u64> = state.boots.iter().map(|boot| boot.end_ms).collect();
        assert_eq!(ends, [7, 6, 5, 4, 3]);
        let outputs: Vec<(&str, u32)> =
            state.outputs.iter().map(|output| (output.connector.as_str(), output.mode.0)).collect();
        assert_eq!(outputs, [("DP-1", 7), ("DP-0", 6), ("DP-2", 5)]);
    }
}
