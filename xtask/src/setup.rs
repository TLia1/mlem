//! The VM's setup mode (docs/development/testing.md, "The test VM"): formats
//! the encrypted disk and writes the real root onto it, in a VM of its own,
//! so that nothing on the host needs root.
//!
//! It runs when there is no disk, with `--fresh`, and when the skeleton in
//! `tests/vm/etc` or the setup's program have changed since the disk was
//! made: the disk's files are written only here.

use std::fs::{self, File};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::cpio::Cpio;
use crate::kernel::Kernel;
use crate::vm::{self, STATIC_TARGET, static_programs};
use crate::{root, run};

/// What the VM's passphrase prompt wants (docs/development/README.md).
pub const PASSPHRASE: &str = "mlem";
/// A second key slot's, typed with a dead key on a French keyboard by the
/// scenario `layout`.
pub const SECOND_PASSPHRASE: &str = "pêche";
/// The LUKS header's UUID, so that the command line can name the disk.
pub const LUKS_UUID: &str = "6d6c656d-766d-4000-8000-0000726f6f74";
/// What the opened disk is called, in `/dev/mapper`.
pub const MAPPED: &str = "root";
/// Sparse: only what is written takes room.
const DISK_SIZE: u64 = 4 << 30;
/// What the setup's program says last when all went well (tests/vm/init).
const DONE: &str = "mlem-vm-init: the disk is ready";

/// The disk, made first if it has to be.
pub fn ensure_disk(dir: &Path, kernel: &Kernel, fresh: bool) -> Result<PathBuf> {
    let disk = dir.join("disk.img");
    let stamp_path = dir.join("disk.stamp");
    let stamp = format!("{:016x}\n", stamp()?);
    let made = fs::read_to_string(&stamp_path).ok();
    let reason = if fresh {
        "--fresh"
    } else if !disk.is_file() || made.is_none() {
        "there is none yet"
    } else if made.as_deref() != Some(stamp.as_str()) {
        "tests/vm/etc, tests/vm/init or the units have changed"
    } else {
        return Ok(disk);
    };
    eprintln!("xtask: formatting the VM's encrypted disk ({reason}); this takes a few seconds");
    let _ = fs::remove_file(&stamp_path);
    format(dir, &disk, kernel)?;
    fs::write(&stamp_path, stamp)?;
    Ok(disk)
}

fn format(dir: &Path, disk: &Path, kernel: &Kernel) -> Result<()> {
    let programs = static_programs()?;
    let init = fs::read(programs.join("mlem-vm-init")).context("reading the setup's program")?;
    let mut cpio = Cpio::new().dir("dev").char_dev("dev/console", 0o600, 5, 1).file("init", 0o755, &init);
    cpio = cpio.dir("modules");
    for (i, module) in kernel.modules()?.iter().enumerate() {
        cpio = cpio.file(&format!("modules/{i:02}.ko"), 0o644, module);
    }
    fs::write(dir.join("setup.cpio"), cpio.finish()).context("writing the setup's initramfs")?;

    let share = dir.join("setup");
    if share.exists() {
        fs::remove_dir_all(&share)?;
    }
    fs::create_dir_all(share.join("root"))?;
    // Read as a key file, whole: no line break.
    fs::write(share.join("passphrase"), PASSPHRASE)?;
    fs::write(share.join("second-passphrase"), SECOND_PASSPHRASE)?;
    fs::write(share.join("uuid"), LUKS_UUID)?;
    crate::vm::copy_tree(&root().join("tests/vm/etc"), &share.join("root/etc"))?;
    // The initramfs's units are in the real root too, as a package would put
    // them: a unit that crosses the switch finds its file there again. Mlem's
    // own are put in place at each boot by the VM's generator, unless the
    // boot is Plymouth's (tests/vm/etc/systemd/system-generators/mlem-vm).
    let copy_units = |from: &str, to: &Path| -> Result<()> {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(root().join(from))? {
            let path = entry?.path();
            if path.extension().is_some_and(|extension| extension == "service") {
                let name = path.file_name().context("a unit without a name")?;
                fs::copy(&path, to.join(name))?;
            }
        }
        Ok(())
    };
    copy_units(UNITS, &share.join("root/etc/systemd/system"))?;
    copy_units(PACKAGED_UNITS, &share.join("root/etc/mlem-vm/units"))?;
    // What this computer's Mrrp needs from /etc, where it is installed
    // (to-mrrp): its PAM files, and the fonts' configuration.
    for (from, to) in mrrp_files()? {
        let to = share.join("root/etc").join(to);
        fs::create_dir_all(to.parent().context("a file in /etc")?)?;
        if from.is_dir() {
            crate::vm::copy_tree(&from, &to)?;
        } else {
            fs::copy(&from, &to).with_context(|| format!("copying {}", from.display()))?;
        }
    }

    let _ = fs::remove_file(disk);
    File::create(disk)?.set_len(DISK_SIZE).with_context(|| format!("making {}", disk.display()))?;
    let log = dir.join("setup.log");
    let mut qemu = vm::qemu_base();
    qemu.current_dir(dir);
    qemu.arg("-kernel").arg(kernel.image()).args(["-initrd", "setup.cpio"]);
    qemu.args(["-append", "console=ttyS0 quiet panic=-1"]);
    qemu.args(["-drive", "if=virtio,format=raw,file=disk.img"]);
    vm::share(&mut qemu, "usr", "/usr", true);
    vm::share(&mut qemu, "setup", "setup", true);
    qemu.args(["-display", "none", "-serial", "file:setup.log"]);
    run(&mut qemu)?;
    let said = fs::read_to_string(&log).unwrap_or_default();
    fs::remove_dir_all(&share)?;
    if !said.contains(DONE) {
        let _ = fs::remove_file(disk);
        bail!("the VM could not format its disk; {}", vm::tail(&log, 20));
    }
    Ok(())
}

/// This computer's files that its Mrrp needs in the VM's /etc, and where
/// they go there; none when Mrrp is not installed.
fn mrrp_files() -> Result<Vec<(PathBuf, PathBuf)>> {
    if !Path::new("/usr/lib/systemd/system/mrrp.service").exists() {
        return Ok(Vec::new());
    }
    let mut files = vec![(PathBuf::from("/etc/fonts"), PathBuf::from("fonts"))];
    for entry in fs::read_dir("/etc/pam.d")? {
        let name = entry?.file_name();
        if name.to_string_lossy().starts_with("mrrp") {
            files.push((Path::new("/etc/pam.d").join(&name), Path::new("pam.d").join(&name)));
        }
    }
    files.sort();
    Ok(files)
}

/// The units that `tests/vm/initcpio/install/mlem-vm` puts in the initramfs.
const UNITS: &str = "tests/vm/initcpio/units";
/// Mlem's own, as the package installs them.
pub const PACKAGED_UNITS: &str = "packaging/systemd";

/// Changes when what the setup writes changes: the skeleton, the units, its
/// program, and the static target's name for that program.
fn stamp() -> Result<u64> {
    let mut hash = Fnv::default();
    hash.write(STATIC_TARGET.as_bytes());
    hash.write(PASSPHRASE.as_bytes());
    hash.write(SECOND_PASSPHRASE.as_bytes());
    hash.write(LUKS_UUID.as_bytes());
    for dir in ["tests/vm/etc", "tests/vm/init", UNITS, PACKAGED_UNITS] {
        hash_tree(&root().join(dir), Path::new(dir), &mut hash)?;
    }
    for (_, to) in mrrp_files()? {
        hash.write(to.as_os_str().as_encoded_bytes());
    }
    Ok(hash.0)
}

fn hash_tree(path: &Path, name: &Path, hash: &mut Fnv) -> Result<()> {
    let mut entries = fs::read_dir(path)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let (path, name) = (entry.path(), name.join(entry.file_name()));
        hash.write(name.as_os_str().as_encoded_bytes());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            hash_tree(&path, &name, hash)?;
        } else if kind.is_symlink() {
            hash.write(fs::read_link(&path)?.as_os_str().as_encoded_bytes());
        } else {
            hash.write(&fs::read(&path)?);
        }
    }
    Ok(())
}

/// FNV-1a, 64 bits: the same from one Rust to the next, unlike std's hasher.
struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv {
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes.iter().chain(&[0xff]) {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hash_is_fnv_1a() {
        // Each write ends with 0xff, so that "ab" + "c" differs from "a" + "bc".
        let mut hash = Fnv(0xcbf2_9ce4_8422_2325);
        for &byte in b"a" {
            hash.0 = (hash.0 ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
        assert_eq!(hash.0, 0xaf63_dc4c_8601_ec8c, "FNV-1a of \"a\"");
        let (mut one, mut two) = (Fnv::default(), Fnv::default());
        one.write(b"ab");
        one.write(b"c");
        two.write(b"a");
        two.write(b"bc");
        assert_ne!(one.0, two.0);
    }
}
