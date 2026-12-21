//! Everything `mlemd` decides, as pure functions: settings, the bundle, the
//! messages between the processes, Plymouth's protocol, systemd's ask files,
//! Catnip's handoff variable, and the splash's state machine
//! (docs/design/architecture.md, "The splash is a state machine").
//!
//! It opens no file and makes no system call, so all of it runs in tests.
//! M1 has the state machine with the plain look's events, the ask files,
//! the kernel's uevents, the bundle's format and the passphrase's buffer.
//! M2 adds Plymouth's protocol and its command; M3 the bridge frame, with
//! Catnip's variable, the firmware's logo and the handoff record. M4 the
//! messages to and from the renderer, `theme.toml`, and the renderer's
//! place in the state machine. M5 the state of earlier boots and the
//! progress made from it, the kernel's log, and the phases.

#![forbid(unsafe_code)]

pub mod ask;
pub mod bundle;
pub mod config;
pub mod env_file;
pub mod handoff;
pub mod kmsg;
pub mod locale;
pub mod picture;
pub mod plain;
pub mod plymouth;
pub mod progress;
pub mod renderer;
pub mod secret;
pub mod sha256;
pub mod splash;
pub mod state;
pub mod sysrq;
pub mod uevent;

pub use splash::{Action, Edit, Event, Locks, OutputId, PromptView, Reply, SecretEdit, Splash, Time, View};
