//! `mlem save` (docs/design/configuration.md, "State"): adds the boot that
//! `mlemd` left in `/run/mlem/boot.toml` to `/var/lib/mlem/state.toml`,
//! which keeps the last five. The state is written in one piece: into a
//! temporary file, synced, renamed, and the folder synced. The boot's file
//! goes once it is saved, so that no boot counts twice.
//!
//! `mlem-save.service` runs it after each boot. The next `mlem bundle`
//! puts the state into the initramfs.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use mlem_core::state::State;

/// `mlemd`'s file, and the state.
pub const BOOT: &str = "/run/mlem/boot.toml";
pub const STATE: &str = "/var/lib/mlem/state.toml";

pub fn run(boot: &Path, state: &Path) -> ExitCode {
    match save(boot, state) {
        Ok(Some(saved)) => {
            let boot = &saved.boots[0];
            println!(
                "mlem save: {} ms, {} units, {} boots of {} in {}",
                boot.end_ms,
                boot.units.len(),
                saved.boots.iter().filter(|kept| kept.theme == boot.theme).count(),
                boot.theme,
                state.display()
            );
            ExitCode::SUCCESS
        }
        Ok(None) => {
            println!("mlem save: there is no boot to save: {} is not there", boot.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("mlem save: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The state with the boot in it, as it was written. None if `mlemd` left
/// no boot.
pub fn save(boot: &Path, state: &Path) -> Result<Option<State>, String> {
    let text = match fs::read_to_string(boot) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", boot.display())),
    };
    let newer = State::read(&text).map_err(|e| format!("{}: {e}", boot.display()))?;
    if newer.boots.is_empty() {
        return Err(format!("{}: there is no boot in it", boot.display()));
    }
    // One that cannot be read is no use to anybody: it starts again.
    let mut saved = match fs::read_to_string(state) {
        Ok(text) => State::read(&text).unwrap_or_else(|e| {
            eprintln!("mlem save: {}: {e}: it starts again", state.display());
            State::default()
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => State::default(),
        Err(e) => return Err(format!("{}: {e}", state.display())),
    };
    saved.add(newer);
    let text = saved.to_toml("Written by mlem save after each boot (Mlem's docs/design/configuration.md, \"State\").");
    write_whole(state, text.as_bytes()).map_err(|e| format!("{}: {e}", state.display()))?;
    fs::remove_file(boot).map_err(|e| format!("{}: {e}", boot.display()))?;
    Ok(Some(saved))
}

/// Writes `path` so that a reader, and a crash, find the old file or the
/// new one.
fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let folder = path.parent().filter(|folder| !folder.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(folder)?;
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let writing = folder.join(format!(".{name}.new"));
    let mut file = File::create(&writing)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&writing, path)?;
    File::open(folder)?.sync_all()
}

#[cfg(test)]
mod tests {
    use mlem_core::state::{Boot, Seen};

    use super::*;

    #[test]
    fn a_boot_is_saved_once_and_the_oldest_go() {
        let folder = std::env::temp_dir().join(format!("mlem-save-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        let (boot, state) = (folder.join("boot.toml"), folder.join("lib/state.toml"));
        assert_eq!(save(&boot, &state), Ok(None));
        for end_ms in 1..=6 {
            let one = State {
                boots: vec![Boot { theme: "default".into(), waiting_ms: 0, end_ms, units: Vec::new() }],
                outputs: vec![Seen { connector: "Virtual-1".into(), mode: (1280, 800) }],
            };
            fs::write(&boot, one.to_toml("")).unwrap();
            let saved = save(&boot, &state).unwrap().unwrap();
            assert!(!boot.exists(), "saved once");
            assert_eq!(saved.boots[0].end_ms, end_ms);
        }
        let saved = State::read(&fs::read_to_string(&state).unwrap()).unwrap();
        let ends: Vec<u64> = saved.boots.iter().map(|boot| boot.end_ms).collect();
        assert_eq!(ends, [6, 5, 4, 3, 2]);
        assert_eq!(saved.outputs.len(), 1);
        // A state that cannot be read starts again.
        fs::write(&state, "version = 7\n").unwrap();
        fs::write(&boot, State { boots: vec![Boot::default()], outputs: Vec::new() }.to_toml("")).unwrap();
        assert_eq!(save(&boot, &state).unwrap().unwrap().boots.len(), 1);
        fs::remove_dir_all(&folder).unwrap();
    }
}
