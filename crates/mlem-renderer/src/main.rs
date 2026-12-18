//! Runs a theme in a sandbox and draws into memory shared with `mlemd`
//! (docs/design/architecture.md, "Processes"). M4 writes it.

#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!("mlem-renderer: not written yet, see docs/development/milestones.md (M4)");
    ExitCode::FAILURE
}
