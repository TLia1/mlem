//! No absolute path in `mlemd` after its start: everything is opened
//! relative to the descriptors it opened for `/dev`, `/sys`, `/run` and
//! `/proc`, which lead to the same mounts after the switch to the real root
//! (docs/design/architecture.md, "Across the switch to the real root").
//!
//! The start-up code opens the folders themselves, `"/dev"` with no slash
//! after it, which this lets through.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use crate::root;

const CRATES: &[&str] = &["crates/mlemd/src", "crates/mlem-sys/src"];
/// The renderer's part of `mlem-sys`, which `mlemd` never calls: the
/// renderer is started afresh in whichever root there is.
const RENDERER_ONLY: &[&str] = &["crates/mlem-sys/src/sandbox.rs", "crates/mlem-sys/src/filter.rs"];
const FOLDERS: &[&str] = &["\"/dev/", "\"/sys/", "\"/run/", "\"/proc/"];

pub fn check() -> Result<()> {
    let mut found = Vec::new();
    for dir in CRATES {
        for file in rust_files(&root().join(dir))? {
            if RENDERER_ONLY.iter().any(|only| file == root().join(only)) {
                continue;
            }
            let text = fs::read_to_string(&file)?;
            found.extend(absolute_paths(&text).into_iter().map(|(line, text)| {
                let file = file.strip_prefix(root()).unwrap_or(&file).display().to_string();
                format!("{file}:{line}: {text}")
            }));
        }
    }
    if !found.is_empty() {
        bail!(
            "an absolute path in mlemd, which would lead nowhere after the switch to the real root:\n{}",
            found.join("\n")
        );
    }
    eprintln!("xtask: mlemd opens nothing by an absolute path");
    Ok(())
}

fn rust_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            files.extend(rust_files(&path)?);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// Lines with a string that starts with one of [`FOLDERS`], outside
/// comments, by number.
fn absolute_paths(text: &str) -> Vec<(usize, &str)> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| {
            let code = line.split("//").next().unwrap_or("");
            FOLDERS.iter().any(|folder| code.contains(folder))
        })
        .map(|(index, line)| (index + 1, line.trim()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_paths_and_lets_folders_through() {
        let text = "let dev = Dir::open(\"/dev\")?;\n// \"/dev/dri\" in a comment\nlet card = File::open(\"/dev/dri/card0\");\n";
        assert_eq!(absolute_paths(text), [(3, "let card = File::open(\"/dev/dri/card0\");")]);
    }
}
