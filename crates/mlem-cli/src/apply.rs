//! `mlem apply` and `mlem theme` (docs/design/configuration.md, "When
//! settings take effect"). Mlem reads its settings, its theme and the
//! keymap only when the initramfs is made, so a change counts from the next
//! image: `mlem apply` checks the settings, then makes every image anew with
//! the generator that is installed. `mlem theme apply` names a theme in
//! `mlem.toml` once it compiles, and does the same.

use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{self, Command, ExitCode};

use mlem_core::config::{self, Config, Severity, theme};
use mlem_core::renderer::OsRelease;
use mlem_theme::{Source, Theme};

use crate::doctor::place;
use crate::settings;

/// The generators Mlem has a hook for, and how each makes every image.
const GENERATORS: [(&str, &[&str]); 2] =
    [("/usr/bin/mkinitcpio", &["-P"]), ("/usr/bin/dracut", &["--regenerate-all", "--force"])];

pub fn apply() -> ExitCode {
    match try_apply() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("mlem apply: {e}");
            ExitCode::FAILURE
        }
    }
}

fn try_apply() -> Result<(), String> {
    is_root()?;
    let (_, problems) = settings::load(Path::new("/"));
    for problem in &problems {
        eprintln!("{}", problem.in_full());
    }
    if problems.iter().any(|problem| problem.severity == Severity::Error) {
        return Err("nothing has been made, since a setting is wrong (see above)".to_owned());
    }
    let Some((program, arguments)) = GENERATORS.iter().find(|(program, _)| Path::new(program).exists()) else {
        return Err("neither mkinitcpio nor dracut is installed: make the initramfs as this system does".to_owned());
    };
    if program.ends_with("mkinitcpio")
        && let Some(hooks) = place::hooks(Path::new("/"))
        && !hooks.iter().any(|hook| hook == "mlem")
    {
        eprintln!("mlem apply: mlem is not in HOOKS of /etc/mkinitcpio.conf: the images are made without Mlem");
    }
    eprintln!("mlem apply: {program} {}", arguments.join(" "));
    let status = Command::new(program).args(*arguments).status().map_err(|e| format!("{program}: {e}"))?;
    if status.success() { Ok(()) } else { Err(format!("{program} failed ({status})")) }
}

/// Root's: the images are in /boot, the settings in /etc.
fn is_root() -> Result<(), String> {
    let uid = fs::metadata("/proc/self").map(|meta| meta.uid()).map_err(|e| format!("/proc/self: {e}"))?;
    if uid == 0 { Ok(()) } else { Err("only root may do this: run it with sudo".to_owned()) }
}

/// The installed themes, a star at the one `mlem.toml` names.
pub fn list() -> ExitCode {
    let (config, _) = settings::load(Path::new("/"));
    let used = config.splash.theme.as_str();
    let themes = mlem_theme::installed();
    let width = themes.iter().map(|theme| theme.name().chars().count()).max().unwrap_or(0).max(theme::PLAIN.len());
    for source in &themes {
        let star = if source.name() == used { '*' } else { ' ' };
        let place = match source.folder() {
            Some(folder) if !source.is_built_in() => folder.display().to_string(),
            _ => "built into the renderer".to_owned(),
        };
        println!("{star} {:width$}  {place}", source.name());
    }
    let star = if used == theme::PLAIN { '*' } else { ' ' };
    println!("{star} {:width$}  no theme: mlemd's plain look", theme::PLAIN);
    if used != theme::PLAIN && !themes.iter().any(|source| source.name() == used) {
        println!("\nmlem.toml names {used}, which is not there: the default theme is shown.");
    }
    ExitCode::SUCCESS
}

/// `mlem theme apply`.
pub fn theme(name: &str, initramfs: bool) -> ExitCode {
    match try_theme(name) {
        Ok(message) => {
            eprintln!("mlem theme apply: {message}");
            if initramfs { apply() } else { ExitCode::SUCCESS }
        }
        Err(e) => {
            eprintln!("mlem theme apply: {e}");
            ExitCode::FAILURE
        }
    }
}

fn try_theme(name: &str) -> Result<String, String> {
    is_root()?;
    let (config, _) = settings::load(Path::new("/"));
    if name != theme::PLAIN {
        let source = Source::find(name)?;
        if let Err(problems) = Theme::load(source, &config.theme_options, OsRelease::default()) {
            let lines: Vec<String> = problems.iter().map(|problem| problem.in_full()).collect();
            return Err(format!("the theme {name} does not compile, so nothing has changed:\n{}", lines.join("\n")));
        }
    }
    let file = Path::new(config::FOLDER).join(config::MAIN_FILE);
    let changed = change(&file, name)?;
    let used = settings::load(Path::new("/")).0.splash.theme;
    if used != name {
        let fragments = Path::new(config::FOLDER).join(config::FRAGMENTS);
        return Err(format!("{} says {name} now, but a file in {} says {used}", file.display(), fragments.display()));
    }
    Ok(if changed {
        format!("{} names the theme {name}", file.display())
    } else {
        format!("{} named the theme {name} already", file.display())
    })
}

/// Names the theme in the file, which is made if it is not there. Whether
/// that changed it.
fn change(file: &Path, name: &str) -> Result<bool, String> {
    let failed = |e: io::Error| format!("{}: {e}", file.display());
    // Where a link goes, not the link itself.
    let target = match fs::canonicalize(file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => file.to_owned(),
        target => target.map_err(failed)?,
    };
    let old = match fs::read_to_string(&target) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        text => Some(text.map_err(failed)?),
    };
    let new = with_theme(old.as_deref().unwrap_or("version = 1\n"), name);
    let mut checked = Config::default();
    let problems = checked.apply(file, &new);
    if checked.splash.theme != name || problems.iter().any(|problem| problem.severity == Severity::Error) {
        return Err(format!(
            "{} cannot be changed safely: name the theme in it yourself, see `mlem check`",
            file.display()
        ));
    }
    if old.as_ref() == Some(&new) {
        return Ok(false);
    }
    replace(&target, &new).map_err(failed)?;
    Ok(true)
}

/// `theme = "NAME"` in `[splash]`: the line that is there replaced, or a
/// new one below the heading, or a new section at the end. The rest of the
/// file, its comments too, stays as it is.
pub fn with_theme(text: &str, name: &str) -> String {
    let setting = format!("theme = \"{name}\"");
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let heading = |line: &str| line.trim_start().starts_with('[');
    let is_splash = |line: &str| {
        line.trim_start()
            .strip_prefix("[splash]")
            .is_some_and(|rest| rest.trim().is_empty() || rest.trim().starts_with('#'))
    };
    match lines.iter().position(|line| is_splash(line)) {
        Some(at) => {
            let end = lines[at + 1..].iter().position(|line| heading(line)).map_or(lines.len(), |n| at + 1 + n);
            let theme_line = (at + 1..end).find(|&index| {
                let line = lines[index].trim_start();
                line.strip_prefix("theme").is_some_and(|rest| rest.trim_start().starts_with('='))
            });
            match theme_line {
                Some(index) => lines[index] = setting,
                None => lines.insert(at + 1, setting),
            }
        }
        None => {
            if lines.last().is_some_and(|line| !line.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push("[splash]".to_owned());
            lines.push(setting);
        }
    }
    lines.join("\n") + "\n"
}

/// Writes a file so that nobody ever sees half of it. It keeps the
/// owner and the mode it had.
fn replace(file: &Path, text: &str) -> io::Result<()> {
    let mut beside = file.as_os_str().to_owned();
    beside.push(format!(".{}", process::id()));
    let beside = PathBuf::from(beside);
    let write = || {
        if let Some(folder) = file.parent() {
            fs::create_dir_all(folder)?;
        }
        let mut new = OpenOptions::new().write(true).create_new(true).mode(0o644).open(&beside)?;
        if let Ok(old) = fs::metadata(file) {
            std::os::unix::fs::fchown(&new, Some(old.uid()), Some(old.gid()))?;
            new.set_permissions(fs::Permissions::from_mode(old.mode() & 0o7777))?;
        }
        new.write_all(text.as_bytes())?;
        new.sync_all()?;
        fs::rename(&beside, file)
    };
    let result = write();
    if result.is_err() {
        let _ = fs::remove_file(&beside);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_packaged_settings() {
        let packaged = include_str!("../../../packaging/mlem.toml");
        let changed = with_theme(packaged, "rise");
        let mut config = Config::default();
        assert!(config.apply(Path::new("mlem.toml"), &changed).is_empty());
        assert_eq!(config.splash.theme, "rise");
        // One line, and nothing else, has changed.
        let before: Vec<&str> = packaged.lines().collect();
        let after: Vec<&str> = changed.lines().collect();
        assert_eq!(before.len(), after.len());
        let differ: Vec<(&&str, &&str)> = before.iter().zip(&after).filter(|(a, b)| a != b).collect();
        assert_eq!(differ, [(&"theme = \"default\"", &"theme = \"rise\"")]);
    }

    #[test]
    fn a_splash_without_a_theme() {
        let text = "version = 1\n\n[splash] # the look\ndetails = true\n\n[display]\ntheme = \"x\"\n";
        assert_eq!(
            with_theme(text, "minimal"),
            "version = 1\n\n[splash] # the look\ntheme = \"minimal\"\ndetails = true\n\n[display]\ntheme = \"x\"\n"
        );
    }

    #[test]
    fn no_splash_at_all() {
        assert_eq!(with_theme("version = 1\n", "rise"), "version = 1\n\n[splash]\ntheme = \"rise\"\n");
        assert_eq!(with_theme("", "rise"), "[splash]\ntheme = \"rise\"\n");
    }

    #[test]
    fn a_commented_theme_stays() {
        let text = "[splash]\n# theme = \"old\"\ntheme=\"default\"\n";
        assert_eq!(with_theme(text, "rise"), "[splash]\n# theme = \"old\"\ntheme = \"rise\"\n");
    }
}
