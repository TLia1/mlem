//! `cargo xtask dist`: the files of the packages, laid out as they are
//! installed (docs/development/packaging.md). `packaging/PKGBUILD` takes them
//! from `target/dist`, and the tests below hold the list to what is in
//! `packaging/`.

use std::fs::{self, Permissions};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::vm::copy_tree;
use crate::{cargo, cargo_command, root, target_dir};

#[derive(Debug)]
pub struct Package {
    name: &'static str,
    /// The crates that have its programs, built for this computer.
    crates: &'static [&'static str],
    /// Built with the C library inside, so that they can run on after the
    /// switch to the real root, when the initramfs's libraries are gone.
    static_crates: &'static [&'static str],
    /// Each with its folder.
    programs: &'static [(&'static str, &'static str)],
    /// From the workspace, and where to.
    files: &'static [(&'static str, &'static str)],
    folders: &'static [(&'static str, &'static str)],
    /// Where, and what it points to.
    links: &'static [(&'static str, &'static str)],
}

pub const MLEM: Package = Package {
    name: "mlem",
    crates: &["mlemd", "mlem-cli"],
    static_crates: &["mlem-renderer"],
    programs: &[("mlem", "usr/bin"), ("mlemd", "usr/lib/mlem"), ("mlem-renderer", "usr/lib/mlem")],
    files: &[
        ("packaging/mlem.toml", "usr/lib/mlem/mlem.toml"),
        ("packaging/systemd/mlem.service", "usr/lib/systemd/system/mlem.service"),
        ("packaging/systemd/mlem-quit-late.service", "usr/lib/systemd/system/mlem-quit-late.service"),
        ("packaging/systemd/mlem-save.service", "usr/lib/systemd/system/mlem-save.service"),
        ("packaging/systemd/mlem-shutdown@.service", "usr/lib/systemd/system/mlem-shutdown@.service"),
        ("packaging/systemd/plymouth-quit.service", "usr/lib/systemd/system/plymouth-quit.service"),
        ("packaging/systemd/plymouth-quit-wait.service", "usr/lib/systemd/system/plymouth-quit-wait.service"),
        ("packaging/initcpio/install/mlem", "usr/lib/initcpio/install/mlem"),
        ("packaging/dracut/90mlem/module-setup.sh", "usr/lib/dracut/modules.d/90mlem/module-setup.sh"),
        ("packaging/tmpfiles.d/mlem.conf", "usr/lib/tmpfiles.d/mlem.conf"),
        ("packaging/man/mlem.1", "usr/share/man/man1/mlem.1"),
        ("packaging/man/mlem.toml.5", "usr/share/man/man5/mlem.toml.5"),
        ("packaging/man/mlem-theme.5", "usr/share/man/man5/mlem-theme.5"),
        ("packaging/man/mlemd.8", "usr/share/man/man8/mlemd.8"),
    ],
    // The default theme is built into the renderer.
    folders: &[("themes/minimal", "usr/share/mlem/themes/minimal"), ("themes/rise", "usr/share/mlem/themes/rise")],
    // Plymouth's command, and the units wanted as Plymouth's package wants
    // its own: by links of the package, so that nothing has to be enabled,
    // and `mlem doctor` finds them (crates/mlem-cli/src/doctor/place.rs).
    // mlem.service is not: in the real root it is for a system whose
    // initramfs has no Mlem, which `systemctl enable mlem` chooses.
    links: &[
        ("usr/bin/plymouth", "mlem"),
        ("usr/lib/systemd/system/multi-user.target.wants/plymouth-quit.service", "../plymouth-quit.service"),
        ("usr/lib/systemd/system/multi-user.target.wants/plymouth-quit-wait.service", "../plymouth-quit-wait.service"),
        ("usr/lib/systemd/system/multi-user.target.wants/mlem-quit-late.service", "../mlem-quit-late.service"),
        ("usr/lib/systemd/system/multi-user.target.wants/mlem-save.service", "../mlem-save.service"),
        ("usr/lib/systemd/system/reboot.target.wants/mlem-shutdown@reboot.service", "../mlem-shutdown@.service"),
        ("usr/lib/systemd/system/poweroff.target.wants/mlem-shutdown@poweroff.service", "../mlem-shutdown@.service"),
        ("usr/lib/systemd/system/halt.target.wants/mlem-shutdown@halt.service", "../mlem-shutdown@.service"),
        ("usr/lib/systemd/system/kexec.target.wants/mlem-shutdown@kexec.service", "../mlem-shutdown@.service"),
    ],
};

/// For those who write themes. It needs a desktop, which the splash does not.
pub const PREVIEW: Package = Package {
    name: "mlem-preview",
    crates: &["mlem-preview"],
    static_crates: &[],
    programs: &[("mlem-preview", "usr/bin")],
    files: &[("packaging/man/mlem-preview.1", "usr/share/man/man1/mlem-preview.1")],
    folders: &[],
    links: &[],
};

/// Puts each package in a folder of its own in `target/dist`.
pub fn run() -> Result<()> {
    let dist = target_dir().join("dist");
    for package in [&MLEM, &PREVIEW] {
        let folder = dist.join(package.name);
        if folder.exists() {
            fs::remove_dir_all(&folder).with_context(|| format!("emptying {}", folder.display()))?;
        }
        package.lay_out(&folder)?;
        eprintln!("xtask: the files of {} are in {}", package.name, folder.display());
    }
    Ok(())
}

impl Package {
    /// Builds the programs, as they are installed: optimised, with
    /// `panic = "abort"`, and with the versions that were tested. Puts all
    /// there is into `folder`, which is new.
    fn lay_out(&self, folder: &Path) -> Result<()> {
        let crates: Vec<&str> = self.crates.iter().flat_map(|name| ["--package", name]).collect();
        cargo(&[&["build", "--quiet", "--release", "--locked"], &crates[..]].concat())?;
        let host = host()?;
        if !self.static_crates.is_empty() {
            build_static(&host, self.static_crates)?;
        }
        for (name, to) in self.programs {
            let is_static = self.static_crates.iter().any(|program| program == name);
            let built = if is_static { target_dir().join(&host).join("release") } else { target_dir().join("release") };
            let from = built.join(name);
            if is_static && has_interpreter(&fs::read(&from)?) {
                bail!(
                    "{name} has come out linked to shared libraries: it would not start after the switch to the real root"
                );
            }
            copy(&from, &folder.join(to).join(name))?;
        }
        for (from, to) in self.files {
            copy(&root().join(from), &folder.join(to))?;
        }
        for (from, to) in self.folders {
            let to = folder.join(to);
            fs::create_dir_all(to.parent().expect("a folder in another"))?;
            copy_tree(&root().join(from), &to)?;
        }
        open(folder)?;
        for (path, target) in self.links {
            let path = folder.join(path);
            fs::create_dir_all(path.parent().expect("a link in a folder"))?;
            symlink(target, &path).with_context(|| format!("linking {}", path.display()))?;
        }
        Ok(())
    }
}

/// This computer's target, such as `x86_64-unknown-linux-gnu`.
fn host() -> Result<String> {
    let out = Command::new("rustc").arg("-vV").current_dir(root()).output().context("running rustc -vV")?;
    let text = String::from_utf8_lossy(&out.stdout);
    let host = text.lines().find_map(|line| line.strip_prefix("host: ")).context("rustc -vV names no host")?;
    Ok(host.trim().to_owned())
}

/// With `--target`, so that the flag reaches the programs and not the
/// build scripts. Whatever flags makepkg or the user give are kept, and
/// this one added: Cargo takes `RUSTFLAGS` before a target's own flags, so
/// the VM's way of giving it (`CARGO_TARGET_…_RUSTFLAGS`) would be lost here.
fn build_static(host: &str, crates: &[&str]) -> Result<()> {
    let mut flags: Vec<String> = match std::env::var("CARGO_ENCODED_RUSTFLAGS") {
        Ok(encoded) if !encoded.is_empty() => encoded.split('\x1f').map(str::to_owned).collect(),
        _ => std::env::var("RUSTFLAGS").unwrap_or_default().split_whitespace().map(str::to_owned).collect(),
    };
    flags.extend(["-C".to_owned(), "target-feature=+crt-static".to_owned()]);
    let mut args = vec!["build", "--quiet", "--release", "--locked", "--target", host];
    args.extend(crates.iter().flat_map(|name| ["--package", name]));
    eprintln!("xtask: cargo {} (static)", args.join(" "));
    let status = cargo_command(&args)
        .env_remove("RUSTFLAGS")
        .env("CARGO_ENCODED_RUSTFLAGS", flags.join("\x1f"))
        .status()
        .context("running cargo")?;
    if !status.success() {
        bail!("building {} failed ({status})", crates.join(", "));
    }
    Ok(())
}

/// Whether an ELF file names a program interpreter, `PT_INTERP`: then it
/// needs `ld.so` and shared libraries.
fn has_interpreter(elf: &[u8]) -> bool {
    let u16_at = |at: usize| elf.get(at..at + 2).map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]) as usize);
    let u64_at = |at: usize| {
        elf.get(at..at + 8).and_then(|bytes| usize::try_from(u64::from_le_bytes(bytes.try_into().ok()?)).ok())
    };
    // Only 64-bit little-endian files are built here.
    if elf.get(..5) != Some(b"\x7fELF\x02") {
        return true;
    }
    let (Some(table), Some(size), Some(count)) = (u64_at(0x20), u16_at(0x36), u16_at(0x38)) else {
        return true;
    };
    const PT_INTERP: u32 = 3;
    (0..count).any(|index| {
        let at = table + index * size;
        elf.get(at..at + 4)
            .is_some_and(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) == PT_INTERP)
    })
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to.parent().expect("a file in a folder"))?;
    fs::copy(from, to).with_context(|| format!("copying {}", from.display()))?;
    Ok(())
}

/// Lets everybody read all of it, whatever this user's umask and Git say.
fn open(path: &Path) -> Result<()> {
    let is_program = fs::metadata(path)?.permissions().mode() & 0o100 != 0;
    fs::set_permissions(path, Permissions::from_mode(if is_program { 0o755 } else { 0o644 }))?;
    if path.is_dir() {
        for entry in fs::read_dir(path)? {
            open(&entry?.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNITS: &str = "usr/lib/systemd/system";

    fn read(path: &str) -> String {
        fs::read_to_string(root().join(path)).unwrap()
    }

    /// Whoever adds a file has to say who installs it.
    #[test]
    fn all_of_packaging_is_installed() {
        // pacman's.
        let mut left: Vec<String> = ["PKGBUILD", "mlem.install"].map(str::to_owned).into();
        left.extend(
            MLEM.files
                .iter()
                .chain(PREVIEW.files)
                .filter_map(|(from, _)| from.strip_prefix("packaging/"))
                .map(str::to_owned),
        );
        let folder = root().join("packaging");
        let mut folders = vec![folder.clone()];
        while let Some(current) = folders.pop() {
            for entry in fs::read_dir(current).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                let name = path.strip_prefix(&folder).unwrap().to_str().unwrap().to_owned();
                assert!(left.contains(&name), "nobody installs packaging/{name}");
            }
        }
    }

    /// Every theme of the repository, but the one in the renderer.
    #[test]
    fn every_theme_is_installed() {
        for entry in fs::read_dir(root().join("themes")).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            let from = format!("themes/{name}");
            assert!(name == "default" || MLEM.folders.iter().any(|(theme, _)| *theme == from), "{from}");
        }
    }

    /// What each unit starts is in the package, where the unit says.
    #[test]
    fn the_units_start_what_is_installed() {
        let installed: Vec<String> = MLEM
            .programs
            .iter()
            .map(|(name, folder)| format!("/{folder}/{name}"))
            .chain(MLEM.links.iter().map(|(path, _)| format!("/{path}")))
            .collect();
        for (from, _) in MLEM.files.iter().filter(|(from, _)| from.ends_with(".service")) {
            for line in read(from).lines().filter(|line| line.starts_with("Exec")) {
                let command = line.split_once('=').unwrap().1.trim_start_matches(['@', '-']);
                let program = command.split_whitespace().next().unwrap();
                assert!(installed.iter().any(|path| path == program), "{from}: {program} is not installed");
            }
        }
    }

    /// The links are what the units' [Install] sections say, but for
    /// mlem.service's, and `mlem doctor` looks for the same.
    #[test]
    fn the_links_are_the_units_own() {
        let mut wanted = Vec::new();
        for (from, _) in MLEM.files.iter().filter(|(from, _)| from.ends_with(".service")) {
            let unit = from.rsplit('/').next().unwrap();
            if unit == "mlem.service" {
                continue;
            }
            for target in read(from).lines().filter_map(|line| line.strip_prefix("WantedBy=")) {
                if let Some(template) = unit.strip_suffix("@.service") {
                    for instance in ["reboot", "poweroff", "halt", "kexec"] {
                        let target = target.replace("%i", instance);
                        wanted.push(format!("{UNITS}/{target}.wants/{template}@{instance}.service"));
                    }
                } else {
                    wanted.push(format!("{UNITS}/{target}.wants/{unit}"));
                }
            }
        }
        let mut links: Vec<String> =
            MLEM.links.iter().map(|(path, _)| (*path).to_owned()).filter(|path| path.starts_with(UNITS)).collect();
        wanted.sort();
        links.sort();
        assert_eq!(links, wanted);
        let doctor = read("crates/mlem-cli/src/doctor/place.rs");
        for link in &links {
            let (target, unit) = link.strip_prefix(UNITS).unwrap()[1..].split_once(".wants/").unwrap();
            assert!(doctor.contains(&format!("(\"{target}\", \"{unit}\")")), "mlem doctor does not look for {link}");
        }
        for (path, target) in MLEM.links.iter().filter(|(path, _)| path.starts_with(UNITS)) {
            let name = target.strip_prefix("../").unwrap();
            let file = format!("{UNITS}/{name}");
            assert!(MLEM.files.iter().any(|(_, to)| *to == file), "{path} points to {file}, which is not installed");
        }
    }

    /// Every section and setting of `mlem.toml` is in its manual page.
    #[test]
    fn the_manual_has_every_setting() {
        let page = read("packaging/man/mlem.toml.5").replace('\\', "");
        let mut settings = 0;
        for line in read("packaging/mlem.toml").lines() {
            let line = line.strip_prefix("# ").unwrap_or(line).trim_end();
            if let Some(section) = line.strip_prefix('[').and_then(|rest| rest.split(']').next()) {
                assert!(page.lines().any(|other| other == format!(".SS [{section}]")), "no [{section}]");
            } else if let Some((name, _)) = line.split_once(" = ")
                && name.bytes().all(|byte| byte.is_ascii_lowercase() || byte == b'_')
                && !["accent", "logo"].contains(&name)
            {
                let starts = [format!(".BR {name} "), format!(".B {name}")];
                let is_there = page.lines().any(|line| line.starts_with(&starts[0]) || line == starts[1]);
                assert!(is_there, "the manual does not have {name}");
                settings += 1;
            }
        }
        assert!(settings > 12, "only {settings} were found");
    }

    /// Every command of `mlem` is in its manual page.
    #[test]
    fn the_manual_has_every_command() {
        let page = read("packaging/man/mlem.1").replace('\\', "");
        let main = read("crates/mlem-cli/src/main.rs");
        let commands = main.split("enum Command {").nth(1).unwrap().split("\n}").next().unwrap();
        let mut count = 0;
        for line in commands.lines().map(str::trim) {
            let Some(name) = line.strip_suffix(" {").or_else(|| line.strip_suffix(',')) else { continue };
            if name.is_empty() || !name.starts_with(char::is_uppercase) || name.contains(' ') {
                continue;
            }
            // ImportPlymouth is import-plymouth.
            let mut command = String::new();
            for (index, c) in name.chars().enumerate() {
                if c.is_uppercase() && index > 0 {
                    command.push('-');
                }
                command.push(c.to_ascii_lowercase());
            }
            assert!(page.contains(&format!(".B {command}")) || page.contains(&format!(".BR {command}")), "{command}");
            count += 1;
        }
        assert!(count >= 11, "only {count} commands were found");
    }

    #[test]
    fn an_elf_file_with_an_interpreter() {
        let mut elf = vec![0u8; 0x100];
        elf[..5].copy_from_slice(b"\x7fELF\x02");
        elf[0x20..0x28].copy_from_slice(&0x40u64.to_le_bytes());
        elf[0x36..0x38].copy_from_slice(&0x38u16.to_le_bytes());
        elf[0x38..0x3a].copy_from_slice(&2u16.to_le_bytes());
        elf[0x40..0x44].copy_from_slice(&1u32.to_le_bytes());
        assert!(!has_interpreter(&elf));
        elf[0x78..0x7c].copy_from_slice(&3u32.to_le_bytes());
        assert!(has_interpreter(&elf));
        assert!(has_interpreter(b"#!/bin/sh"));
    }
}
