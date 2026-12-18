//! The system calls of `mlemd` and the renderer: KMS, evdev, uevents, VTs,
//! `efivarfs`, memory files, signals and `mlock`.
//!
//! The one crate with `unsafe` code. Each block carries a `// SAFETY:`
//! comment (docs/development/README.md, "Build rules"). M1 writes it.
