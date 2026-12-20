//! The VM's setup mode (docs/development/testing.md, "The test VM"): formats
//! the encrypted disk and writes the real root onto it, in a VM of its own,
//! so that nothing on the host needs root.
//!
//! It runs when there is no disk, with `--fresh`, and when the skeleton in
//! `tests/vm/etc` or the setup's program have changed since the disk was
//! made: the disk's files are written only here.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use rustix::process::{Pid, Signal, kill_process};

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
/// A disk beside the root's, which a scenario attaches, and the real root
/// opens from that scenario's crypttab, `tests/vm/etc/mlem-vm/crypttab.NAME`.
#[derive(Debug, Clone, Copy)]
pub struct MoreDisk {
    pub name: &'static str,
    /// Its LUKS UUID, which the crypttab names.
    pub uuid: &'static str,
    pub passphrase: &'static str,
    /// Sealed to the TPM with these PCRs, as systemd-cryptenroll's
    /// `--tpm2-pcrs=` has them, with a recovery key, and then without its
    /// passphrase: what the TPM gives, or the recovery key, opens it.
    pub pcrs: Option<&'static str>,
}

/// The passphrase of `second` and `third`.
pub const MORE_PASSPHRASE: &str = "chat";

/// Every disk of the setup beside the root's.
///
/// `two-disks` has the first three: `same` has the root's passphrase, which
/// systemd has kept, and asks nothing; the other two ask at once after the
/// switch, with the same passphrase, so that the order does not matter.
///
/// `token` has the last two, which only the TPM and a recovery key open:
/// `tpm` is sealed to PCR 15 as it is at that point of every boot, zero,
/// since nothing measures into it without a UKI; `moved` to a value it
/// never has, as when a PCR has moved since the enrolment.
pub const MORE_DISKS: [MoreDisk; 5] = [
    MoreDisk { name: "same", uuid: "6d6c656d-766d-4000-8000-000073616d65", passphrase: PASSPHRASE, pcrs: None },
    MoreDisk { name: "second", uuid: "6d6c656d-766d-4000-8000-00007365636f", passphrase: MORE_PASSPHRASE, pcrs: None },
    MoreDisk { name: "third", uuid: "6d6c656d-766d-4000-8000-000074686972", passphrase: MORE_PASSPHRASE, pcrs: None },
    MoreDisk {
        name: "tpm",
        uuid: "6d6c656d-766d-4000-8000-000000746d70",
        passphrase: MORE_PASSPHRASE,
        pcrs: Some("15:sha256=0000000000000000000000000000000000000000000000000000000000000000"),
    },
    MoreDisk {
        name: "moved",
        uuid: "6d6c656d-766d-4000-8000-006d6f766564",
        passphrase: MORE_PASSPHRASE,
        pcrs: Some("15:sha256=6d6c656d6d6c656d6d6c656d6d6c656d6d6c656d6d6c656d6d6c656d6d6c656d"),
    },
];
/// The disks of `two-disks`.
pub const TWO_DISKS: [&str; 3] = ["same", "second", "third"];
/// The disks of `token`.
pub const TOKEN_DISKS: [&str; 2] = ["tpm", "moved"];
/// A LUKS2 header is 16 MiB; the rest holds nothing.
const MORE_SIZE: u64 = 32 << 20;
/// What the setup's program says last when all went well (tests/vm/init).
const DONE: &str = "mlem-vm-init: the disk is ready";
/// What it says of each recovery key it enrolled, followed by the disk's
/// name and the key.
const RECOVERY_KEY: &str = "mlem-vm-init: recovery key ";
/// The disks' recovery keys, a line each: name, key. Made by the setup,
/// with the TPM's state in [`TPM_STATE`].
const RECOVERY_KEYS: &str = "recovery-keys";
/// The TPM's state, as swtpm keeps it: the setup's, which each VM with a
/// TPM starts from a copy of.
pub const TPM_STATE: &str = "tpm";

/// One of [`MORE_DISKS`], beside the root's.
pub fn more_disk(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("disk-{name}.img"))
}

/// The recovery key the setup enrolled for the disk `name`.
pub fn recovery_key(dir: &Path, name: &str) -> Result<String> {
    let keys = fs::read_to_string(dir.join(RECOVERY_KEYS))
        .context("the VM's disks have no recovery keys: they were set up without swtpm")?;
    keys.lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(' ').map(str::to_owned))
        .with_context(|| format!("no recovery key for {name}"))
}

/// Whether this computer has swtpm, which gives a VM a TPM.
pub fn has_swtpm() -> bool {
    Command::new("swtpm").arg("--version").output().is_ok_and(|output| output.status.success())
}

/// swtpm, for one VM: QEMU's TPM, whose state is in `state`. It is ended
/// when this goes.
#[derive(Debug)]
pub struct Swtpm(Child);

impl Swtpm {
    /// Starts it, and waits for its socket, `state/swtpm.sock`. `-chardev
    /// socket,id=tpm,path=…` and the rest of [`Swtpm::qemu_args`] connect
    /// QEMU to it.
    pub fn start(state: &Path) -> Result<Self> {
        if !has_swtpm() {
            bail!("a VM with a TPM needs swtpm, which this computer does not have (pacman -S swtpm)");
        }
        let socket = state.join("swtpm.sock");
        let _ = fs::remove_file(&socket);
        let child = Command::new("swtpm")
            .arg("socket")
            .arg("--tpm2")
            .arg(format!("--tpmstate=dir={}", state.display()))
            .arg(format!("--ctrl=type=unixio,path={}", socket.display()))
            .arg(format!("--log=file={},level=1", state.join("swtpm.log").display()))
            .stdin(Stdio::null())
            .spawn()
            .context("starting swtpm")?;
        let mut swtpm = Self(child);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !socket.exists() {
            if let Some(status) = swtpm.0.try_wait()? {
                bail!("swtpm stopped at once ({status}); {}", vm::tail(&state.join("swtpm.log"), 10));
            }
            if Instant::now() > deadline {
                bail!("swtpm made no socket within 5 s");
            }
            thread::sleep(Duration::from_millis(10));
        }
        Ok(swtpm)
    }

    /// QEMU's arguments for the TPM of `state`, relative to QEMU's folder.
    pub fn qemu_args(state: &str) -> [String; 6] {
        [
            "-chardev".to_owned(),
            format!("socket,id=tpm,path={state}/swtpm.sock"),
            "-tpmdev".to_owned(),
            "emulator,id=tpm0,chardev=tpm".to_owned(),
            "-device".to_owned(),
            "tpm-crb,tpmdev=tpm0".to_owned(),
        ]
    }
}

impl Drop for Swtpm {
    fn drop(&mut self) {
        // Its state is written as it changes: SIGTERM loses nothing.
        if let Ok(None) = self.0.try_wait() {
            let _ = kill_process(Pid::from_child(&self.0), Signal::TERM);
        }
        let _ = self.0.wait();
    }
}

/// The disk, made first if it has to be, with [`MORE_DISKS`].
pub fn ensure_disk(dir: &Path, kernel: &Kernel, fresh: bool) -> Result<PathBuf> {
    let disk = dir.join("disk.img");
    let stamp_path = dir.join("disk.stamp");
    let stamp = format!("{:016x}\n", stamp()?);
    let made = fs::read_to_string(&stamp_path).ok();
    let reason = if fresh {
        "--fresh"
    } else if !disk.is_file()
        || made.is_none()
        || MORE_DISKS.iter().any(|more| !more_disk(dir, more.name).is_file())
        || (has_swtpm() && !dir.join(RECOVERY_KEYS).is_file())
    {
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
    // Each of the other disks, as /dev/vdb and on: its UUID, passphrase,
    // and the PCRs it is sealed to, where there is a TPM.
    let tpm = has_swtpm();
    let more: String = MORE_DISKS
        .iter()
        .map(|more| match more.pcrs.filter(|_| tpm) {
            Some(pcrs) => format!("{} {} {} {pcrs}\n", more.name, more.uuid, more.passphrase),
            None => format!("{} {} {}\n", more.name, more.uuid, more.passphrase),
        })
        .collect();
    fs::write(share.join("more-disks"), more)?;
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
    for more in MORE_DISKS {
        let path = more_disk(dir, more.name);
        let _ = fs::remove_file(&path);
        File::create(&path)?.set_len(MORE_SIZE).with_context(|| format!("making {}", path.display()))?;
    }
    let log = dir.join("setup.log");
    let mut qemu = vm::qemu_base();
    qemu.current_dir(dir);
    qemu.arg("-kernel").arg(kernel.image()).args(["-initrd", "setup.cpio"]);
    qemu.args(["-append", "console=ttyS0 quiet panic=-1"]);
    qemu.args(["-drive", "if=virtio,format=raw,file=disk.img"]);
    for more in MORE_DISKS {
        qemu.arg("-drive").arg(format!("if=virtio,format=raw,file=disk-{}.img", more.name));
    }
    vm::share(&mut qemu, "usr", "/usr", true);
    vm::share(&mut qemu, "setup", "setup", true);
    qemu.args(["-display", "none", "-serial", "file:setup.log"]);
    // A new TPM, which the disks of `token` are sealed to.
    let state = dir.join(TPM_STATE);
    let _ = fs::remove_dir_all(&state);
    let _ = fs::remove_file(dir.join(RECOVERY_KEYS));
    let swtpm = if tpm {
        fs::create_dir(&state)?;
        qemu.args(Swtpm::qemu_args(TPM_STATE));
        Some(Swtpm::start(&state)?)
    } else {
        eprintln!("xtask: without swtpm, the disks of `token` are not sealed to a TPM, and it cannot run");
        None
    };
    run(&mut qemu)?;
    drop(swtpm);
    let said = fs::read_to_string(&log).unwrap_or_default();
    fs::remove_dir_all(&share)?;
    if !said.contains(DONE) {
        let _ = fs::remove_file(disk);
        bail!("the VM could not format its disk; {}", vm::tail(&log, 20));
    }
    if tpm {
        let keys: String = said
            .lines()
            .filter_map(|line| line.trim_end_matches('\r').split_once(RECOVERY_KEY).map(|(_, key)| format!("{key}\n")))
            .collect();
        let sealed = MORE_DISKS.iter().filter(|more| more.pcrs.is_some()).count();
        if keys.lines().count() != sealed {
            let _ = fs::remove_file(disk);
            bail!("the setup enrolled {} recovery keys, not {sealed}; {}", keys.lines().count(), vm::tail(&log, 20));
        }
        fs::write(dir.join(RECOVERY_KEYS), keys)?;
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
    for more in MORE_DISKS {
        hash.write(format!("{} {} {} {:?}", more.name, more.passphrase, more.uuid, more.pcrs).as_bytes());
    }
    // Set up again once swtpm is there.
    hash.write(if has_swtpm() { b"tpm" } else { b"no tpm" });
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
