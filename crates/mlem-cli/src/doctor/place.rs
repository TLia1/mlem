//! Mlem's place in the system: its programs, the initramfs's hooks, whether
//! the images were made after the settings changed, and the units of the
//! real root (docs/development/packaging.md). Everything is read below
//! `root`, so that the tests can make one of their own.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::{Finding, Level, finding};

/// The units that the package enables with links of its own, as
/// Plymouth's package does, and what wants each.
pub const WANTED: [(&str, &str); 8] = [
    ("multi-user.target", "plymouth-quit.service"),
    ("multi-user.target", "plymouth-quit-wait.service"),
    ("multi-user.target", "mlem-quit-late.service"),
    ("multi-user.target", "mlem-save.service"),
    ("reboot.target", "mlem-shutdown@reboot.service"),
    ("poweroff.target", "mlem-shutdown@poweroff.service"),
    ("halt.target", "mlem-shutdown@halt.service"),
    ("kexec.target", "mlem-shutdown@kexec.service"),
];

/// Where unit files are, the administrator's first.
const UNIT_FOLDERS: [&str; 3] = ["etc/systemd/system", "run/systemd/system", "usr/lib/systemd/system"];

/// What `mlem bundle` reads, and so what a new initramfs needs after a
/// change: the settings, the keyboard and language, the programs, the themes.
const INPUTS: [&str; 5] = ["etc/mlem", "etc/vconsole.conf", "etc/locale.conf", "usr/lib/mlem", "usr/share/mlem/themes"];

pub fn programs(root: &Path) -> Vec<Finding> {
    let mut out = Vec::new();
    for program in ["usr/lib/mlem/mlemd", "usr/lib/mlem/mlem-renderer"] {
        if !root.join(program).is_file() {
            out.push(finding(Level::Problem, format!("/{program} is not there: the package is not installed")));
        }
    }
    match fs::read_link(root.join("usr/bin/plymouth")) {
        Ok(target) if target.file_name().is_some_and(|name| name == "mlem") => {}
        Ok(_) | Err(_) if root.join("usr/bin/plymouth").exists() => out.push(finding(
            Level::Note,
            "/usr/bin/plymouth is not Mlem's: it still speaks to Mlem, which listens where Plymouth would",
        )),
        _ => out.push(finding(Level::Problem, "there is no /usr/bin/plymouth: display managers call it")),
    }
    if out.is_empty() {
        out.push(finding(Level::Ok, "mlemd, the renderer and /usr/bin/plymouth are Mlem's"));
    }
    out
}

/// The hooks of mkinitcpio's `HOOKS`, as `/etc/mkinitcpio.conf` and then
/// its drop-ins set them. None without mkinitcpio, or if it cannot be read.
pub fn hooks(root: &Path) -> Option<Vec<String>> {
    let main = fs::read_to_string(root.join("etc/mkinitcpio.conf")).ok()?;
    let mut texts = vec![main];
    let mut drop_ins: Vec<PathBuf> = fs::read_dir(root.join("etc/mkinitcpio.conf.d"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "conf"))
        .collect();
    drop_ins.sort();
    texts.extend(drop_ins.iter().filter_map(|path| fs::read_to_string(path).ok()));
    hooks_from(&texts)
}

/// `HOOKS=(…)` and `HOOKS+=(…)` in shell files, in order. A setting that is
/// computed, as with `$(…)`, is not followed.
pub fn hooks_from(texts: &[String]) -> Option<Vec<String>> {
    let mut hooks = None;
    for text in texts {
        let code: String = text
            .lines()
            .map(|line| {
                // A comment starts with `#` at the start of a word.
                let end = line
                    .char_indices()
                    .find(|&(at, c)| c == '#' && (at == 0 || line[..at].ends_with(char::is_whitespace)))
                    .map_or(line.len(), |(at, _)| at);
                &line[..end]
            })
            .collect::<Vec<_>>()
            .join("\n");
        let mut rest = code.as_str();
        while let Some(at) = rest.find("HOOKS") {
            let before = &rest[..at];
            let after = &rest[at + "HOOKS".len()..];
            rest = after;
            if !(before.is_empty() || before.ends_with(char::is_whitespace) || before.ends_with(';')) {
                continue;
            }
            let (adds, after) = match (after.strip_prefix("+=("), after.strip_prefix("=(")) {
                (Some(after), _) => (true, after),
                (None, Some(after)) => (false, after),
                (None, None) => continue,
            };
            let Some(end) = after.find(')') else { return hooks };
            let words = after[..end].split_whitespace().map(|word| word.trim_matches(['"', '\'']).to_owned());
            let list = hooks.get_or_insert_with(Vec::new);
            if !adds {
                list.clear();
            }
            list.extend(words.filter(|word| !word.is_empty()));
            rest = &after[end..];
        }
    }
    hooks
}

/// Mlem in mkinitcpio's `HOOKS`, after `systemd`, and Plymouth no more.
pub fn hook_findings(hooks: &[String]) -> Vec<Finding> {
    let at = |name: &str| hooks.iter().position(|hook| hook == name);
    let mut out = Vec::new();
    match (at("systemd"), at("mlem")) {
        (_, None) => out.push(finding(
            Level::Problem,
            "mlem is not in HOOKS of /etc/mkinitcpio.conf: the initramfs has no Mlem. Put it after systemd, in the \
             place of plymouth",
        )),
        (None, Some(_)) => out.push(finding(
            Level::Problem,
            "HOOKS has mlem but not systemd: Mlem needs systemd in the initramfs, and leaves itself out",
        )),
        (Some(systemd), Some(mlem)) if mlem < systemd => {
            out.push(finding(Level::Problem, "mlem comes before systemd in HOOKS: it is left out of the image"));
        }
        (Some(_), Some(_)) => out.push(finding(Level::Ok, "mlem is in HOOKS, after systemd")),
    }
    if at("plymouth").is_some() || at("sd-plymouth").is_some() {
        out.push(finding(
            Level::Problem,
            "plymouth is still in HOOKS: take it out, since Mlem takes its place, and its hook is gone with Plymouth",
        ));
    }
    if at("kms").is_none() {
        out.push(finding(
            Level::Note,
            "no kms in HOOKS: the GPU's driver is not in the initramfs, and Mlem has simpledrm alone until the \
             switch to the real root",
        ));
    }
    out
}

/// Images made before what goes into them changed. Mlem's settings are read
/// only when an image is made (docs/design/configuration.md, "When settings
/// take effect").
pub fn image_findings(root: &Path, esps: &[PathBuf]) -> Vec<Finding> {
    let Some((newest, changed)) = newest(&INPUTS.map(|input| root.join(input))) else {
        return Vec::new();
    };
    let mut images = Vec::new();
    let mut unreadable = Vec::new();
    let mut look = |folder: &Path, wanted: fn(&str) -> bool| match fs::read_dir(folder) {
        Ok(entries) => images.extend(
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.file_name().and_then(|name| name.to_str()).is_some_and(wanted)),
        ),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => unreadable.push(folder.to_owned()),
        Err(_) => {}
    };
    look(&root.join("boot"), |name| name.starts_with("initramfs-") && name.ends_with(".img"));
    for esp in esps {
        look(&esp.join("EFI/Linux"), |name| name.to_ascii_lowercase().ends_with(".efi"));
    }
    images.sort();
    images.dedup();
    let mut out = Vec::new();
    for folder in unreadable {
        out.push(finding(Level::Note, format!("{}: cannot be read (run as root)", folder.display())));
    }
    let mut current = 0;
    for image in &images {
        match fs::metadata(image).and_then(|meta| meta.modified()) {
            Ok(made) if made >= newest => current += 1,
            Ok(_) => out.push(finding(
                Level::Problem,
                format!(
                    "{} was made before {} changed: it boots with the old settings until `sudo mlem apply` makes it anew",
                    image.display(),
                    changed.display()
                ),
            )),
            Err(e) => out.push(finding(Level::Note, format!("{}: {e}", image.display()))),
        }
    }
    if current > 0 && out.iter().all(|finding| finding.level != Level::Problem) {
        out.insert(0, finding(Level::Ok, format!("{current} images, each made after the last change to Mlem")));
    } else if images.is_empty() && out.is_empty() {
        out.push(finding(Level::Note, "no initramfs found in /boot, nor a UKI on the ESP: not compared"));
    }
    out
}

/// The newest file under any of `paths`, and when it changed.
fn newest(paths: &[PathBuf]) -> Option<(SystemTime, PathBuf)> {
    let mut stack: Vec<PathBuf> = paths.to_vec();
    let mut found: Option<(SystemTime, PathBuf)> = None;
    while let Some(path) = stack.pop() {
        let Ok(meta) = fs::symlink_metadata(&path) else { continue };
        if meta.is_dir() {
            stack.extend(fs::read_dir(&path).into_iter().flatten().flatten().map(|entry| entry.path()));
            continue;
        }
        if let Ok(modified) = meta.modified()
            && found.as_ref().is_none_or(|(newest, _)| modified > *newest)
        {
            found = Some((modified, path));
        }
    }
    found
}

/// The units of the real root: there, not masked, and wanted by their
/// targets. And Plymouth's own, which must not be.
pub fn unit_findings(root: &Path) -> Vec<Finding> {
    let mut out = Vec::new();
    let file_of = |unit: &str| {
        let file = unit.split_once('@').map_or_else(|| unit.to_owned(), |(prefix, _)| format!("{prefix}@.service"));
        UNIT_FOLDERS.iter().map(|folder| root.join(folder).join(&file)).find(|path| path.exists())
    };
    let masked = |unit: &str| {
        UNIT_FOLDERS[..2]
            .iter()
            .any(|folder| fs::read_link(root.join(folder).join(unit)).is_ok_and(|to| to == Path::new("/dev/null")))
    };
    for (target, unit) in WANTED {
        if file_of(unit).is_none() {
            out.push(finding(Level::Problem, format!("{unit} is not installed")));
        } else if masked(unit) {
            out.push(finding(Level::Problem, format!("{unit} is masked")));
        } else if !UNIT_FOLDERS
            .iter()
            .any(|folder| root.join(folder).join(format!("{target}.wants")).join(unit).exists())
        {
            out.push(finding(Level::Problem, format!("{target} does not want {unit}: nothing starts it")));
        }
    }
    if let Some(quit) = file_of("plymouth-quit.service")
        && !fs::read_to_string(&quit).is_ok_and(|text| text.contains("mlem"))
    {
        out.push(finding(Level::Problem, format!("{} is Plymouth's, not Mlem's", quit.display())));
    }
    if file_of("plymouth-start.service").is_some() && !masked("plymouth-start.service") {
        out.push(finding(
            Level::Problem,
            "Plymouth's plymouth-start.service is there, and not masked: in the real root, it starts plymouthd over \
             Mlem",
        ));
    }
    if out.is_empty() {
        out.push(finding(Level::Ok, format!("the {} units of the real root are there, and wanted", WANTED.len())));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels(findings: &[Finding]) -> Vec<Level> {
        findings.iter().map(|finding| finding.level).collect()
    }

    fn texts(texts: &[&str]) -> Vec<String> {
        texts.iter().map(|text| (*text).to_owned()).collect()
    }

    #[test]
    fn hooks_in_shell() {
        let laptop = "# HOOKS=(base udev)\nHOOKS=(base systemd plymouth autodetect microcode modconf kms keyboard \
                      sd-vconsole block filesystems fsck)\n";
        let hooks = hooks_from(&texts(&[laptop, "MODULES+=(i915 nvidia)\n"])).unwrap();
        assert_eq!(hooks[..3], ["base", "systemd", "plymouth"]);
        let several = "HOOKS=(\n  base\n  systemd # the one Mlem needs\n  \"mlem\"\n)\nHOOKS+=(fsck)\nMY_HOOKS=(x)\n";
        assert_eq!(hooks_from(&texts(&[several])).unwrap(), ["base", "systemd", "mlem", "fsck"]);
        // A drop-in replaces them.
        assert_eq!(hooks_from(&texts(&[several, "HOOKS=(base udev)"])).unwrap(), ["base", "udev"]);
        assert_eq!(hooks_from(&texts(&["MODULES=()"])), None);
    }

    #[test]
    fn mlem_after_systemd() {
        let hooks = |text: &str| hook_findings(&text.split_whitespace().map(str::to_owned).collect::<Vec<_>>());
        assert_eq!(levels(&hooks("base systemd mlem kms")), [Level::Ok]);
        assert_eq!(levels(&hooks("base systemd plymouth kms")), [Level::Problem, Level::Problem]);
        assert_eq!(levels(&hooks("base mlem systemd kms")), [Level::Problem]);
        assert_eq!(levels(&hooks("base udev mlem")), [Level::Problem, Level::Note]);
    }

    /// A root of its own.
    fn root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("mlem-doctor-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn link(root: &Path, path: &str, to: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(to, path).unwrap();
    }

    /// The units as the package installs them.
    fn installed(root: &Path) {
        let units = "usr/lib/systemd/system";
        for unit in ["plymouth-quit.service", "plymouth-quit-wait.service", "mlem-quit-late.service"] {
            write(root, &format!("{units}/{unit}"), "ExecStart=/usr/bin/mlem quit\n");
        }
        write(root, &format!("{units}/mlem-save.service"), "ExecStart=/usr/bin/mlem save\n");
        write(root, &format!("{units}/mlem-shutdown@.service"), "ExecStart=@/usr/lib/mlem/mlemd\n");
        for (target, unit) in WANTED {
            let file = unit.split_once('@').map_or(unit.to_owned(), |(prefix, _)| format!("{prefix}@.service"));
            link(root, &format!("{units}/{target}.wants/{unit}"), &format!("../{file}"));
        }
    }

    #[test]
    fn the_units() {
        let root = root("units");
        installed(&root);
        assert_eq!(levels(&unit_findings(&root)), [Level::Ok]);
        link(&root, "etc/systemd/system/mlem-shutdown@reboot.service", "/dev/null");
        write(&root, "usr/lib/systemd/system/plymouth-start.service", "ExecStart=/usr/bin/plymouthd\n");
        let found = unit_findings(&root);
        assert_eq!(levels(&found), [Level::Problem, Level::Problem], "{found:?}");
        assert!(found[0].text.contains("mlem-shutdown@reboot.service is masked"), "{found:?}");
        link(&root, "etc/systemd/system/plymouth-start.service", "/dev/null");
        assert_eq!(levels(&unit_findings(&root)), [Level::Problem]);
    }

    #[test]
    fn units_that_are_missing() {
        let root = root("no-units");
        write(&root, "usr/lib/systemd/system/plymouth-quit.service", "ExecStart=/usr/bin/plymouth quit\n");
        let found = unit_findings(&root);
        assert!(found.iter().any(|f| f.text.contains("mlem-save.service is not installed")), "{found:?}");
        assert!(found.iter().any(|f| f.text.contains("does not want plymouth-quit.service")), "{found:?}");
        assert!(found.iter().any(|f| f.text.contains("is Plymouth's, not Mlem's")), "{found:?}");
    }

    #[test]
    fn images_after_the_settings() {
        let root = root("images");
        write(&root, "boot/initramfs-linux.img", "old");
        std::thread::sleep(std::time::Duration::from_millis(20));
        write(&root, "etc/mlem/mlem.toml", "version = 1\n");
        let found = image_findings(&root, &[]);
        assert_eq!(levels(&found), [Level::Problem], "{found:?}");
        assert!(found[0].text.contains("mlem.toml changed"), "{found:?}");
        std::thread::sleep(std::time::Duration::from_millis(20));
        write(&root, "boot/initramfs-linux.img", "new");
        write(&root, "boot/initramfs-linux-fallback.img", "new");
        let found = image_findings(&root, &[]);
        assert_eq!(levels(&found), [Level::Ok], "{found:?}");
        assert!(found[0].text.starts_with("2 images"), "{found:?}");
    }

    #[test]
    fn the_programs() {
        let root = root("programs");
        assert_eq!(levels(&programs(&root)), [Level::Problem, Level::Problem, Level::Problem]);
        write(&root, "usr/lib/mlem/mlemd", "");
        write(&root, "usr/lib/mlem/mlem-renderer", "");
        write(&root, "usr/bin/mlem", "");
        link(&root, "usr/bin/plymouth", "mlem");
        assert_eq!(levels(&programs(&root)), [Level::Ok]);
    }
}
