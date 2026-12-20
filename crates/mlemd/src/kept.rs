//! What a boot leaves in `/run/mlem` when it ends, for what comes after it:
//!
//! - `boot.toml`, the boot as the state machine noted it, which `mlem save`
//!   adds to the earlier boots (docs/design/configuration.md, "State");
//! - `bundle`, a copy of the initramfs's bundle, root's alone: the `mlemd`
//!   that `mlem-shutdown@.service` starts in the real root has no initramfs
//!   to read it from (docs/design/handoff.md, "On the way down").
//!
//! Each is written under another name and renamed, so that a reader finds
//! the whole file or none. `/run` is a `tmpfs`: the copy of the bundle
//! costs its size in memory until the machine stops.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

use mlem_core::state::{BOOT_FILE, State};
use mlem_sys::Dir;

/// In `/run`, as the handoff record's.
pub const FOLDER: &str = "mlem";

/// The copy of the bundle, in [`FOLDER`].
pub const BUNDLE: &str = "bundle";

/// Writes the boot for `mlem save`.
pub fn write_boot(run: &Dir, state: &State) -> io::Result<()> {
    let text = state.to_toml("Written by mlemd at the end of the boot, for mlem save.");
    let folder = folder(run)?;
    let writing = format!("{BOOT_FILE}.new");
    folder.write(&writing, text.as_bytes(), 0o644)?;
    folder.rename(&writing, BOOT_FILE)
}

/// Copies the bundle, which is read from `bundle` without moving its
/// offset: the renderer shares it. Returns how many bytes it has.
pub fn keep_bundle(run: &Dir, bundle: &File, limit: u64) -> io::Result<u64> {
    let mut bytes = Vec::new();
    let mut chunk = vec![0; 1 << 20];
    loop {
        let read = bundle.read_at(&mut chunk, bytes.len() as u64)?;
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..read]);
        if bytes.len() as u64 > limit {
            return Err(io::Error::other(format!("it is larger than {} MiB", limit >> 20)));
        }
    }
    let folder = folder(run)?;
    let writing = format!("{BUNDLE}.new");
    folder.write(&writing, &bytes, 0o600)?;
    folder.rename(&writing, BUNDLE)?;
    Ok(bytes.len() as u64)
}

fn folder(run: &Dir) -> io::Result<Dir> {
    run.create_dirs(FOLDER, 0o755)?;
    run.dir(FOLDER)
}

#[cfg(test)]
mod tests {
    use mlem_core::state::Boot;

    use super::*;

    #[test]
    fn the_boot_and_the_bundle_are_left() {
        let path = std::env::temp_dir().join(format!("mlemd-kept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir(&path).unwrap();
        let run = Dir::open(path.to_str().unwrap()).unwrap();
        let boot = Boot { theme: "default".into(), waiting_ms: 1, end_ms: 2, units: vec![("a.service".into(), 1)] };
        let state = State { boots: vec![boot], outputs: Vec::new() };
        write_boot(&run, &state).unwrap();
        let text = std::fs::read_to_string(path.join("mlem/boot.toml")).unwrap();
        assert_eq!(State::read(&text), Ok(state));

        let source = path.join("source");
        std::fs::write(&source, vec![7; 3 << 20]).unwrap();
        let file = File::open(&source).unwrap();
        assert_eq!(keep_bundle(&run, &file, 4 << 20).unwrap(), 3 << 20);
        assert_eq!(std::fs::read(path.join("mlem/bundle")).unwrap(), vec![7; 3 << 20]);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(path.join("mlem/bundle")).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(keep_bundle(&run, &file, 1 << 20).is_err());
        std::fs::remove_dir_all(&path).unwrap();
    }
}
