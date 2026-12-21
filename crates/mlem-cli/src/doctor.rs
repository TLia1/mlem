//! `mlem doctor`: what keeps the boot's picture whole, checked on the
//! running system (docs/design/handoff.md, "From the kernel to Mlem").
//! Between Catnip's last frame and `mlemd` nobody draws, and the picture
//! stays only if nobody writes to the screen: that is settled by the
//! kernel's command line, its configuration and the UKIs on the ESP, not
//! by Mlem.
//!
//! Then Mlem's own place (M7): its programs, the initramfs's hooks and
//! whether the images are newer than the settings, the units of the real
//! root, the settings and the theme, and the keyboard the passphrase is
//! typed with at Mlem and at the console. Last, what Catnip and the
//! firmware left this boot, which is what `mlemd` started from, and how
//! `mlemd` fared.
//!
//! It changes nothing, and needs no rights, but some files only root may
//! read. It fails if something is wrong, not for a note.

mod keymap;
pub(crate) mod place;

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use mlem_core::config::{Severity, theme};
use mlem_core::handoff::{Bgrt, Variable, variable};
use mlem_core::picture::Picture;
use mlem_core::renderer::OsRelease;
use mlem_theme::{Source, Theme};

use crate::settings;

/// How a finding counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    Note,
    Problem,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub level: Level,
    pub text: String,
}

fn finding(level: Level, text: impl Into<String>) -> Finding {
    Finding { level, text: text.into() }
}

pub fn run(esp: Option<&Path>) -> ExitCode {
    let mut problems = 0;
    let mut section = |title: &str, findings: Vec<Finding>| {
        println!("{title}");
        for finding in findings {
            let level = match finding.level {
                Level::Ok => "ok     ",
                Level::Note => "note   ",
                Level::Problem => {
                    problems += 1;
                    "problem"
                }
            };
            println!("  {level}  {}", finding.text);
        }
        println!();
    };
    let root = Path::new("/");
    let command_line = fs::read_to_string("/proc/cmdline").unwrap_or_default();
    section("The kernel's command line", command_line_findings(&command_line));
    section("The kernel's configuration", config_findings());
    let esps = esp.map_or_else(|| ["/efi", "/boot", "/boot/efi"].map(PathBuf::from).to_vec(), |esp| vec![esp.into()]);
    section("Unified kernel images", uki_findings(&esps));
    section("Mlem's place", place_findings(root, &esps));
    section("Settings and theme", settings_findings(root));
    let vconsole = fs::read_to_string("/etc/vconsole.conf").unwrap_or_default();
    let table = fs::read_to_string(keymap::KBD_MODEL_MAP).unwrap_or_default();
    section("The keyboard", keymap::findings(&vconsole, &table));
    let mut this_boot = boot_findings();
    this_boot.extend(mlemd_findings());
    section("This boot", this_boot);
    if problems == 0 {
        println!("No problems.");
        ExitCode::SUCCESS
    } else {
        println!("{problems} {}.", if problems == 1 { "problem" } else { "problems" });
        ExitCode::FAILURE
    }
}

/// The programs, the initramfs's generator and its images, the units.
fn place_findings(root: &Path, esps: &[PathBuf]) -> Vec<Finding> {
    let mut out = place::programs(root);
    match place::hooks(root) {
        Some(hooks) => {
            let has_mlem = hooks.iter().any(|hook| hook == "mlem");
            out.extend(place::hook_findings(&hooks));
            if has_mlem {
                out.extend(place::image_findings(root, esps));
            }
        }
        None if root.join("usr/bin/dracut").exists() => out.push(finding(
            Level::Note,
            "dracut: its module 90mlem is included while Mlem is installed, as Plymouth's was (not tried yet)",
        )),
        None => out.push(finding(Level::Note, "neither mkinitcpio's HOOKS nor dracut is to be found: not checked")),
    }
    out.extend(place::unit_findings(root));
    out
}

/// What `mlem check` says, and whether the theme compiles, as `mlem bundle`
/// does when the initramfs is made.
fn settings_findings(root: &Path) -> Vec<Finding> {
    let (config, problems) = settings::load(root);
    let mut out: Vec<Finding> = problems
        .iter()
        .map(|problem| {
            let level = if problem.severity == Severity::Error { Level::Problem } else { Level::Note };
            finding(level, problem.in_full())
        })
        .collect();
    if out.is_empty() {
        out.push(finding(Level::Ok, "`mlem check` finds nothing wrong"));
    }
    let name = config.splash.theme.as_str();
    if name == theme::PLAIN {
        out.push(finding(Level::Ok, "the plain look, without a theme"));
        return out;
    }
    let source = match Source::find(name) {
        Ok(source) => source,
        Err(e) => {
            out.push(finding(Level::Problem, format!("{e}: the default theme is shown")));
            return out;
        }
    };
    let built_in = source.is_built_in();
    match Theme::load(source, &config.theme_options, OsRelease::default()) {
        Ok(theme) => {
            out.extend(theme.problems().iter().map(|problem| finding(Level::Note, problem.in_full())));
            let built_in = if built_in { ", the one built into the renderer" } else { "" };
            out.push(finding(Level::Ok, format!("the theme {name} compiles{built_in}")));
        }
        Err(problems) => {
            out.extend(problems.iter().map(|problem| finding(Level::Problem, problem.in_full())));
            out.push(finding(Level::Problem, format!("the theme {name} does not compile: the default theme is shown")));
        }
    }
    out
}

/// How `mlemd` fared this boot, from systemd and from its journal.
fn mlemd_findings() -> Vec<Finding> {
    let properties = "--property=LoadState,ActiveState,SubState,Result,InactiveExitTimestampMonotonic";
    let Ok(out) = Command::new("systemctl").args(["show", "mlem.service", properties]).output() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let value = |key: &str| text.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix('=')).unwrap_or("");
    if value("LoadState") == "not-found" {
        return Vec::new();
    }
    let mut found = Vec::new();
    if value("InactiveExitTimestampMonotonic") == "0" {
        found.push(finding(Level::Note, "mlemd did not run this boot"));
        return found;
    }
    match value("Result") {
        "success" if value("ActiveState") == "active" => {
            found.push(finding(Level::Ok, format!("mlemd runs ({})", value("SubState"))));
        }
        "success" => found.push(finding(Level::Ok, "mlemd ran this boot, and ended as it should")),
        result => found.push(finding(
            Level::Problem,
            format!("mlemd ended this boot with {result}: `mlem log` says what went before"),
        )),
    }
    if let Ok(entries) = crate::log::journal("0")
        && !entries.is_empty()
    {
        let errors = entries.iter().filter(|entry| entry.priority <= 3).count();
        let warnings = entries.iter().filter(|entry| entry.priority == 4).count();
        found.push(match (warnings, errors) {
            (0, 0) => finding(Level::Ok, "no warning and no error in its journal this boot"),
            _ => finding(
                Level::Note,
                format!("{warnings} warnings and {errors} errors in its journal this boot: `mlem log` shows them"),
            ),
        });
    }
    found
}

/// `quiet`, and no `fbcon=nodefer`.
pub fn command_line_findings(command_line: &str) -> Vec<Finding> {
    let words: Vec<&str> = command_line.split_whitespace().collect();
    let mut out = Vec::new();
    if words.contains(&"quiet") {
        out.push(finding(Level::Ok, "quiet: neither the kernel nor the EFI stub writes over the picture"));
    } else {
        out.push(finding(Level::Problem, "no `quiet`: the EFI stub's and the kernel's messages show over the picture"));
    }
    if words
        .iter()
        .any(|word| word.strip_prefix("fbcon=").is_some_and(|value| value.split(',').any(|v| v == "nodefer")))
    {
        out.push(finding(Level::Problem, "fbcon=nodefer: the console takes the screen as its driver loads"));
    }
    if words.contains(&"mlem.enable=0") || words.contains(&"plymouth.enable=0") {
        out.push(finding(Level::Note, "Mlem is turned off for this boot (mlem.enable=0 or plymouth.enable=0)"));
    }
    out
}

fn config_findings() -> Vec<Finding> {
    let release = fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    let release = release.trim();
    let mut text = String::new();
    let mut from = None;
    if let Ok(file) = fs::File::open("/proc/config.gz")
        && flate2::read::GzDecoder::new(file).take(16 << 20).read_to_string(&mut text).is_ok()
    {
        from = Some("/proc/config.gz".to_owned());
    } else {
        for path in [format!("/usr/lib/modules/{release}/build/.config"), format!("/boot/config-{release}")] {
            if let Ok(found) = fs::read_to_string(&path) {
                text = found;
                from = Some(path);
                break;
            }
        }
    }
    let Some(from) = from else {
        return vec![finding(Level::Note, format!("the configuration of {release} is not to be found: not checked"))];
    };
    let mut out = config_text_findings(&text);
    for finding in &mut out {
        finding.text = format!("{} ({from})", finding.text);
    }
    out.extend(fbdev_finding());
    out
}

/// What a kernel's `.config` says.
pub fn config_text_findings(text: &str) -> Vec<Finding> {
    let value = |key: &str| {
        text.lines().find_map(|line| line.strip_prefix(key).and_then(|rest| rest.strip_prefix('=')).map(str::to_owned))
    };
    let mut out = Vec::new();
    const DEFERRED: &str = "CONFIG_FRAMEBUFFER_CONSOLE_DEFERRED_TAKEOVER";
    match value(DEFERRED).as_deref() {
        Some("y") => out.push(finding(Level::Ok, format!("{DEFERRED}: the console waits for its first line"))),
        _ if value("CONFIG_FRAMEBUFFER_CONSOLE").is_none() => {
            out.push(finding(Level::Ok, "no framebuffer console at all"));
        }
        _ => out.push(finding(
            Level::Problem,
            format!("{DEFERRED} is not set: the console takes the screen as its driver loads, and blanks it"),
        )),
    }
    match value("CONFIG_DRM_SIMPLEDRM").as_deref() {
        Some("y") => out.push(finding(Level::Ok, "CONFIG_DRM_SIMPLEDRM: Mlem has a screen before the GPU's driver")),
        _ => out.push(finding(
            Level::Note,
            "no CONFIG_DRM_SIMPLEDRM built in: Mlem has no screen until the GPU's driver loads",
        )),
    }
    out
}

/// The kernel's fbdev client, which drew a black frame of its own when a
/// driver arrived (docs/design/handoff.md, "What M0 found").
fn fbdev_finding() -> Option<Finding> {
    let value = match fs::read_to_string("/sys/module/drm_kms_helper/parameters/fbdev_emulation") {
        Ok(value) => value,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Some(finding(Level::Note, "whether the kernel's fbdev emulation is on, root may read"));
        }
        Err(_) => return None,
    };
    Some(match value.trim() {
        "Y" | "1" => {
            finding(Level::Note, "the kernel's fbdev emulation is on: some drivers show a black frame as they arrive")
        }
        _ => finding(Level::Ok, "the kernel's fbdev emulation is off"),
    })
}

/// A `.splash` section in any UKI under the ESPs' `EFI/Linux`.
fn uki_findings(esps: &[PathBuf]) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut seen = 0;
    for esp in esps {
        let dir = esp.join("EFI/Linux");
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                out.push(finding(Level::Note, format!("{}: cannot be read (run as root)", dir.display())));
                continue;
            }
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("efi")) {
                continue;
            }
            let mut head = Vec::new();
            if fs::File::open(&path).and_then(|file| file.take(64 << 10).read_to_end(&mut head)).is_err() {
                out.push(finding(Level::Note, format!("{}: cannot be read (run as root)", path.display())));
                continue;
            }
            seen += 1;
            if pe_sections(&head).is_some_and(|sections| sections.iter().any(|name| name == ".splash")) {
                out.push(finding(
                    Level::Problem,
                    format!("{} has a .splash section: systemd-stub draws it over Catnip's frame", path.display()),
                ));
            }
        }
    }
    if seen > 0 && out.iter().all(|finding| finding.level != Level::Problem) {
        out.insert(0, finding(Level::Ok, format!("{seen} UKIs, none with a .splash section")));
    } else if out.is_empty() {
        out.push(finding(Level::Ok, "no UKI under EFI/Linux"));
    }
    out
}

/// The names of a PE image's sections, from its headers.
pub fn pe_sections(image: &[u8]) -> Option<Vec<String>> {
    let u16_at = |at: usize| Some(u16::from_le_bytes(image.get(at..at + 2)?.try_into().ok()?) as usize);
    let u32_at = |at: usize| Some(u32::from_le_bytes(image.get(at..at + 4)?.try_into().ok()?) as usize);
    if image.get(..2)? != b"MZ" {
        return None;
    }
    let pe = u32_at(0x3c)?;
    if image.get(pe..pe + 4)? != b"PE\0\0" {
        return None;
    }
    let count = u16_at(pe + 6)?;
    let optional = u16_at(pe + 20)?;
    let table = pe + 24 + optional;
    (0..count)
        .map(|index| {
            let name = image.get(table + index * 40..table + index * 40 + 8)?;
            let end = name.iter().position(|&byte| byte == 0).unwrap_or(8);
            Some(String::from_utf8_lossy(&name[..end]).into_owned())
        })
        .collect()
}

/// What Catnip and the firmware said this boot.
fn boot_findings() -> Vec<Finding> {
    let mut out = Vec::new();
    let name = format!("/sys/firmware/efi/efivars/{}-{}", variable::NAME, variable::GUID);
    match fs::read(&name) {
        Ok(bytes) if bytes.len() >= 4 => {
            let attributes = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            out.push(match Variable::parse(attributes, &bytes[4..]) {
                Ok(variable) => finding(Level::Ok, format!("Catnip left {}", describe(&variable))),
                Err(problem) => finding(Level::Problem, format!("Catnip's handoff variable is not used: {problem}")),
            });
        }
        _ => out.push(finding(
            Level::Note,
            "Catnip left no handoff variable: Catnip without display.handoff, or another boot loader",
        )),
    }
    let bgrt = Path::new("/sys/firmware/acpi/bgrt");
    let text = |file: &str| fs::read_to_string(bgrt.join(file)).ok();
    match (text("status"), text("xoffset"), text("yoffset")) {
        (Some(status), Some(x), Some(y)) => {
            let size = fs::read(bgrt.join("image")).ok().and_then(|image| Picture::bmp_size(&image));
            let size = size.map_or_else(|| "an image Mlem does not read".to_owned(), |(w, h)| format!("{w}x{h}"));
            match Bgrt::parse(&status, &x, &y) {
                Some(table) => {
                    let doubt = table.doubt().map_or_else(String::new, |doubt| format!(", but {doubt}"));
                    out.push(finding(
                        Level::Note,
                        format!("the firmware's logo: {size}, at {}, {}{doubt}", table.x, table.y),
                    ));
                }
                None => out.push(finding(Level::Note, "the firmware's BGRT cannot be read")),
            }
        }
        _ => out.push(finding(Level::Note, "the firmware has no BGRT: no logo of its own")),
    }
    out
}

fn describe(variable: &Variable) -> String {
    let (width, height) = variable.mode;
    let mut text = format!("{width}x{height}, {}", mlem_core::handoff::hex(variable.colour));
    match &variable.picture {
        Some(placed) => {
            let source = match placed.source {
                mlem_core::handoff::variable::PictureSource::FirmwareLogo => "the firmware's logo",
                mlem_core::handoff::variable::PictureSource::Theme => "its theme's picture",
            };
            text.push_str(&format!(", {source} at {}", placed.rect));
        }
        None => text.push_str(", no picture"),
    }
    if !variable.drew {
        text.push_str(", drawn by the firmware");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels(findings: &[Finding]) -> Vec<Level> {
        findings.iter().map(|finding| finding.level).collect()
    }

    #[test]
    fn the_command_line() {
        assert_eq!(levels(&command_line_findings("root=/dev/x quiet rw")), [Level::Ok]);
        assert_eq!(levels(&command_line_findings("root=/dev/x rw")), [Level::Problem]);
        let findings = command_line_findings("quiet fbcon=map:1,nodefer");
        assert_eq!(levels(&findings), [Level::Ok, Level::Problem]);
        assert!(findings[1].text.starts_with("fbcon=nodefer"));
    }

    #[test]
    fn the_configuration() {
        let good =
            "CONFIG_FRAMEBUFFER_CONSOLE=y\nCONFIG_FRAMEBUFFER_CONSOLE_DEFERRED_TAKEOVER=y\nCONFIG_DRM_SIMPLEDRM=y\n";
        assert_eq!(levels(&config_text_findings(good)), [Level::Ok, Level::Ok]);
        let bad = "CONFIG_FRAMEBUFFER_CONSOLE=y\n# CONFIG_FRAMEBUFFER_CONSOLE_DEFERRED_TAKEOVER is not set\nCONFIG_DRM_SIMPLEDRM=m\n";
        assert_eq!(levels(&config_text_findings(bad)), [Level::Problem, Level::Note]);
        assert_eq!(levels(&config_text_findings("CONFIG_DRM_SIMPLEDRM=y\n")), [Level::Ok, Level::Ok]);
    }

    #[test]
    fn sections_of_a_pe_image() {
        let mut image = vec![0u8; 0x200];
        image[..2].copy_from_slice(b"MZ");
        image[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        image[0x80..0x84].copy_from_slice(b"PE\0\0");
        image[0x86..0x88].copy_from_slice(&2u16.to_le_bytes());
        image[0x94..0x96].copy_from_slice(&0x10u16.to_le_bytes());
        let table = 0x80 + 24 + 0x10;
        image[table..table + 6].copy_from_slice(b".linux");
        image[table + 40..table + 47].copy_from_slice(b".splash");
        assert_eq!(pe_sections(&image).unwrap(), [".linux", ".splash"]);
        assert_eq!(pe_sections(b"MZ"), None);
    }
}
