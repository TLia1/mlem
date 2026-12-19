//! Lines for the journal, on standard error (docs/design/robustness.md,
//! "Logging"). journald reads the `<N>` in front as the line's priority.
//!
//! Nothing that was typed is ever logged, nor how much: the state machine's
//! events and actions are written without it, even with `mlem.debug=1`.

use std::sync::atomic::{AtomicBool, Ordering};

static DEBUG: AtomicBool = AtomicBool::new(false);

pub fn set_debug(on: bool) {
    DEBUG.store(on, Ordering::Relaxed);
}

pub fn debug_enabled() -> bool {
    DEBUG.load(Ordering::Relaxed)
}

/// A line at syslog's priority `level`.
pub fn line(level: u8, text: std::fmt::Arguments<'_>) {
    eprintln!("<{level}>{text}");
}

macro_rules! info {
    ($($arg:tt)*) => { $crate::log::line(6, format_args!($($arg)*)) };
}

macro_rules! warning {
    ($($arg:tt)*) => { $crate::log::line(4, format_args!($($arg)*)) };
}

macro_rules! error {
    ($($arg:tt)*) => { $crate::log::line(3, format_args!($($arg)*)) };
}

/// Only with `mlem.debug=1`.
macro_rules! debug {
    ($($arg:tt)*) => {
        if $crate::log::debug_enabled() {
            $crate::log::line(7, format_args!($($arg)*))
        }
    };
}

pub(crate) use {debug, error, info, warning};
