//! The `mlem` command, which answers as `plymouth` too
//! (docs/design/compatibility.md, "The `plymouth` command"). M2 writes it.

#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!("mlem: not written yet, see docs/development/milestones.md (M2)");
    ExitCode::FAILURE
}
