//! Reading `/etc/mlem/mlem.toml` and `/etc/mlem/mlem.d/*.toml`
//! (docs/design/configuration.md, "Settings"), for `mlem check` and
//! `mlem bundle`, which run the same code and say the same.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use mlem_core::config::{self, Config, Problem, Severity};

/// The settings in `root`/etc/mlem. Files that are not there change nothing.
pub fn load(root: &Path) -> (Config, Vec<Problem>) {
    let folder = root.join(config::FOLDER.trim_start_matches('/'));
    let mut config = Config::default();
    let mut problems = Vec::new();
    let (fragments, unreadable) = fragments(&folder.join(config::FRAGMENTS));
    problems.extend(unreadable);
    for file in std::iter::once(folder.join(config::MAIN_FILE)).chain(fragments) {
        match fs::read_to_string(&file) {
            Ok(text) => problems.extend(config.apply(&file, &text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => problems.push(unusable(&file, &e)),
        }
    }
    if !config::is_theme_name(&config.splash.theme) {
        problems.push(Problem {
            file: folder.join(config::MAIN_FILE),
            place: None,
            severity: Severity::Error,
            message: format!("splash.theme: {:?} cannot be the name of a theme's folder", config.splash.theme),
        });
        config.splash.theme = Config::default().splash.theme;
    }
    (config, problems)
}

/// `mlem check`: every problem with its whole path, as compilers write
/// them, then a total. It fails on an error, not on warnings alone.
pub fn check(root: &Path) -> ExitCode {
    let (_, problems) = load(root);
    for problem in &problems {
        println!("{}", problem.in_full());
    }
    let errors = problems.iter().filter(|problem| problem.severity == Severity::Error).count();
    let warnings = problems.len() - errors;
    let count = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    match (errors, warnings) {
        (0, 0) => println!("No problems."),
        (0, warnings) => println!("{}.", count(warnings, "warning")),
        (errors, 0) => println!("{}.", count(errors, "error")),
        (errors, warnings) => println!("{}, {}.", count(errors, "error"), count(warnings, "warning")),
    }
    if errors == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

/// The fragments in the order of their names.
fn fragments(folder: &Path) -> (Vec<PathBuf>, Option<Problem>) {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return (Vec::new(), None),
        Err(e) => return (Vec::new(), Some(unusable(folder, &e))),
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| entry.file_name().to_str().is_some_and(config::is_fragment))
        .map(|entry| entry.path())
        .collect();
    files.sort();
    (files, None)
}

fn unusable(file: &Path, e: &io::Error) -> Problem {
    Problem {
        file: file.to_owned(),
        place: None,
        severity: Severity::Error,
        message: format!("the file cannot be read: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_files_in_order() {
        let root = std::env::temp_dir().join(format!("mlem-settings-{}", std::process::id()));
        let folder = root.join("etc/mlem");
        fs::create_dir_all(folder.join("mlem.d")).unwrap();
        assert_eq!(load(&root), (Config::default(), Vec::new()));

        fs::write(folder.join("mlem.toml"), "[splash]\ntheme = \"a\"\ndetails = true\n").unwrap();
        fs::write(folder.join("mlem.d/20-b.toml"), "[splash]\ntheme = \"b\"\n").unwrap();
        fs::write(folder.join("mlem.d/10-c.toml"), "[splash]\ntheme = \"c\"\nshow_after = 1\n").unwrap();
        fs::write(folder.join("mlem.d/30-d.toml~"), "[splash]\ntheme = \"d\"\n").unwrap();
        let (config, problems) = load(&root);
        assert_eq!(problems, []);
        assert_eq!((config.splash.theme.as_str(), config.splash.details, config.splash.show_after), ("b", true, 1));

        fs::write(folder.join("mlem.d/40-e.toml"), "[splash]\ntheme = \"../e\"\n").unwrap();
        let (config, problems) = load(&root);
        assert_eq!(config.splash.theme, "default");
        assert_eq!(problems.len(), 1, "{problems:?}");
        fs::remove_dir_all(&root).unwrap();
    }
}
