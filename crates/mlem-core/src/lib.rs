//! Everything `mlemd` decides, as pure functions: settings, the bundle, the
//! messages between the processes, Plymouth's protocol, systemd's ask files,
//! Catnip's handoff variable, and the splash's state machine
//! (docs/design/architecture.md, "The splash is a state machine").
//!
//! It opens no file and makes no system call, so all of it runs in tests.
//! M1 writes the state machine; for now this is the crate's place.

#![forbid(unsafe_code)]
