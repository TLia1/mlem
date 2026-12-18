//! Mlem's daemon (docs/design/architecture.md): it holds the display, the
//! keyboard and the passphrase. M1 writes it.

#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!("mlemd: not written yet, see docs/development/milestones.md (M1)");
    ExitCode::FAILURE
}
