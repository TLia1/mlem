//! The camera (docs/development/testing.md, "Seeing a gap"): watches the
//! test VM's screen from the host, from power-on, and compares what it saw
//! with what should have been there.
//!
//! Every 20 ms it asks QEMU for the screen (`screendump` over QMP), and
//! keeps each picture that differs from the one before, with its time. A
//! [`Film`] is the result, and [`Film::expect`] reports the first frame that
//! is not one of the expected pictures, in their order.
//!
//! It sees everything from power-on, the firmware and the boot loader
//! included, and only what QEMU shows: `virtio-vga-gl` writes no
//! `screendump` (Mrrp, VM). A gap shorter than 20 ms can slip between two
//! looks; the monitor in the VM sees those.

#![forbid(unsafe_code)]

mod camera;
mod film;
mod picture;
mod qmp;

pub use camera::Camera;
pub use film::{Expected, Film, Frame, Look, Mismatch};
pub use picture::{Difference, Picture};
pub use qmp::Qmp;
