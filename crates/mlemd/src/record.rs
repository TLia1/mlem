//! The handoff record in `/run/mlem` (docs/design/handoff.md, "To the
//! display manager"): written when `deactivate` lets the display manager
//! take over, before the answer, and deleted at `quit` and at `reactivate`.
//!
//! The frames first, then the record, under another name and renamed: a
//! reader finds the whole record or none. The frames are root's alone, the
//! record is for everybody.

use std::io;

use mlem_core::handoff::record::{self, Output};
use mlem_sys::Dir;

// In `/run`, beside what the end of the boot leaves there.
use crate::kept::FOLDER;

const WRITING: &str = "handoff.toml.new";

/// Writes the record for `outputs`, each with its number and its last
/// frame. Returns how many frames were written.
pub fn write(run: &Dir, outputs: Vec<(Output, u32, Vec<u8>)>) -> io::Result<usize> {
    run.create_dirs(FOLDER, 0o755)?;
    let folder = run.dir(FOLDER)?;
    remove_in(&folder)?;
    let mut written = 0;
    let mut kept = Vec::new();
    for (mut output, number, pixels) in outputs {
        let name = record::frame_file(number);
        match folder.write(&name, &pixels, 0o600) {
            Ok(()) => {
                output.frame = Some(name);
                written += 1;
            }
            // The record says there is no frame.
            Err(e) => crate::log::warning!("handoff record: {e}"),
        }
        kept.push(output);
    }
    folder.write(WRITING, record::to_toml(&kept).as_bytes(), 0o644)?;
    folder.rename(WRITING, record::FILE)?;
    Ok(written)
}

/// Deletes the record and its frames, and the folder if nothing else is
/// in it: after the boot, `boot.toml` and the bundle's copy are.
pub fn remove(run: &Dir) -> io::Result<()> {
    let folder = match run.dir(FOLDER) {
        Ok(folder) => folder,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    remove_in(&folder)?;
    run.remove_dir(FOLDER)
}

/// The record first: without it, the frames are nobody's.
fn remove_in(folder: &Dir) -> io::Result<()> {
    folder.remove(record::FILE)?;
    folder.remove(WRITING)?;
    for name in folder.names()? {
        if record::is_record_file(&name) {
            folder.remove(&name)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use mlem_core::handoff::Bridge;
    use mlem_core::plain::Rgb;

    use super::*;

    #[test]
    fn written_and_removed() {
        let path = std::env::temp_dir().join(format!("mlemd-record-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir(&path).unwrap();
        let run = Dir::open(path.to_str().unwrap()).unwrap();
        let output = |connector: &str| Output {
            connector: connector.to_owned(),
            mode: (2, 1),
            frame: None,
            bridge: Bridge::colour(Rgb(0, 0, 0)),
        };
        // A frame of an earlier record goes.
        run.create_dirs(FOLDER, 0o755).unwrap();
        run.dir(FOLDER).unwrap().write("frame-9.xrgb", b"old", 0o600).unwrap();
        let written = write(&run, vec![(output("Virtual-1"), 0, vec![1; 8]), (output("HDMI-A-1"), 3, vec![2; 8])]);
        assert_eq!(written.unwrap(), 2);
        let mut names = std::fs::read_dir(path.join(FOLDER))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, ["frame-0.xrgb", "frame-3.xrgb", "handoff.toml"]);
        let text = std::fs::read_to_string(path.join(FOLDER).join("handoff.toml")).unwrap();
        assert!(text.contains("connector = \"HDMI-A-1\"\nmode = [2, 1]\nframe = \"frame-3.xrgb\"\n"), "{text}");
        use std::os::unix::fs::PermissionsExt;
        let mode = |name: &str| std::fs::metadata(path.join(FOLDER).join(name)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode("frame-0.xrgb"), 0o600);
        assert_eq!(mode("handoff.toml") & 0o600, 0o600);
        remove(&run).unwrap();
        assert!(!path.join(FOLDER).exists());
        remove(&run).unwrap();
        std::fs::remove_dir_all(&path).unwrap();
    }
}
