//! The test VM's setup mode (docs/development/testing.md, "The test VM"): the
//! `/init` of an initramfs that formats the encrypted disk and writes the
//! real root onto it, then powers off.
//!
//! `cargo xtask vm` runs it on the VM's first boot and after `--fresh`. It
//! is linked statically, because `/usr` is not there yet when it starts. It
//! uses the host's `cryptsetup` and `mkfs.ext4`, from the host's `/usr`, so
//! that nothing on the host needs root.
//!
//! The VM gets the disk as `/dev/vda` and two folders of the host: `usr`,
//! and `setup`, which holds `passphrase`, `uuid` and `root/`, the files of
//! the new root. From M5 on, `/dev/vdb` and the next are the disks of
//! `two-disks` and `token`, which `setup/more-disks` names, a line each:
//! name, UUID, passphrase, and the PCRs it is sealed to, if it is. They
//! are only formatted: nothing is written on them. A disk with PCRs is
//! sealed to the VM's TPM, swtpm, with `systemd-cryptenroll`, and given a
//! recovery key in place of its passphrase; the key goes to the serial
//! port, where xtask reads it.

#![forbid(unsafe_code)]

use std::ffi::CStr;
use std::fs::{self, Permissions};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use rustix::fs::sync;
use rustix::mount::{MountFlags, UnmountFlags, mount, unmount};
use rustix::system::{RebootCommand, init_module, reboot};

const DISK: &str = "/dev/vda";
/// The name of the opened disk, as the VM's command line has it later.
const MAPPED: &str = "root";
/// What `cargo xtask vm` looks for in the serial log.
const DONE: &str = "mlem-vm-init: the disk is ready";

fn main() {
    match run() {
        Ok(()) => eprintln!("{DONE}"),
        Err(e) => eprintln!("mlem-vm-init: {e:#}"),
    }
    sync();
    // Returning would end the VM too, with a kernel panic that buries the message.
    let _ = reboot(RebootCommand::PowerOff);
}

fn run() -> Result<()> {
    load_modules(Path::new("/modules"))?;
    for dir in ["proc", "sys", "dev", "run", "tmp", "usr", "setup", "mnt"] {
        fs::create_dir_all(dir).with_context(|| format!("creating /{dir}"))?;
    }
    mount("proc", "/proc", "proc", MountFlags::empty(), None).context("mounting /proc")?;
    mount("sysfs", "/sys", "sysfs", MountFlags::empty(), None).context("mounting /sys")?;
    mount("devtmpfs", "/dev", "devtmpfs", MountFlags::empty(), None).context("mounting /dev")?;
    for dir in ["/run", "/tmp"] {
        mount("tmpfs", dir, "tmpfs", MountFlags::empty(), c"mode=0755").with_context(|| format!("mounting {dir}"))?;
    }
    mount_9p("usr", MountFlags::RDONLY)?;
    mount_9p("setup", MountFlags::RDONLY)?;
    for (link, target) in [("bin", "usr/bin"), ("sbin", "usr/bin"), ("lib", "usr/lib"), ("lib64", "usr/lib")] {
        symlink(target, link).with_context(|| format!("linking /{link}"))?;
    }

    // From the host's /usr from now on.
    run_program("modprobe", &["dm_crypt"])?;
    let uuid = fs::read_to_string("/setup/uuid").context("reading /setup/uuid")?;
    let key = "--key-file=/setup/passphrase";
    // A quick key derivation: the VM boots hundreds of times, and its
    // passphrase is written in the repository anyway.
    #[rustfmt::skip]
    run_program("cryptsetup", &[
        "luksFormat", "--batch-mode", "--type", "luks2", "--uuid", uuid.trim(), "--label", "mlem-vm",
        "--pbkdf", "argon2id", "--pbkdf-memory", "65536", "--pbkdf-parallel", "1", "--pbkdf-force-iterations", "4",
        key, DISK,
    ])?;
    // A second passphrase with a dead key on a French keyboard, for the
    // scenario `layout` (docs/development/testing.md).
    #[rustfmt::skip]
    run_program("cryptsetup", &[
        "luksAddKey", "--batch-mode",
        "--pbkdf", "argon2id", "--pbkdf-memory", "65536", "--pbkdf-parallel", "1", "--pbkdf-force-iterations", "4",
        key, DISK, "/setup/second-passphrase",
    ])?;
    run_program("cryptsetup", &["open", key, DISK, MAPPED])?;
    let device = format!("/dev/mapper/{MAPPED}");
    run_program("mkfs.ext4", &["-q", "-L", "mlem-vm-root", &device])?;
    mount(&*device, "/mnt", "ext4", MountFlags::empty(), None).context("mounting the new root")?;
    write_root(Path::new("/setup/root"), Path::new("/mnt"))?;
    unmount("/mnt", UnmountFlags::empty()).context("unmounting the new root")?;
    run_program("cryptsetup", &["close", MAPPED])?;

    let more = fs::read_to_string("/setup/more-disks").context("reading /setup/more-disks")?;
    for (line, letter) in more.lines().zip(b'b'..) {
        let (name, uuid, passphrase, pcrs) = match line.split(' ').collect::<Vec<_>>()[..] {
            [name, uuid, passphrase] => (name, uuid, passphrase, None),
            [name, uuid, passphrase, pcrs] => (name, uuid, passphrase, Some(pcrs)),
            _ => bail!("/setup/more-disks: {line:?}"),
        };
        // A key file is read whole: no line break.
        fs::write("/tmp/key", passphrase)?;
        let disk = format!("/dev/vd{}", char::from(letter));
        #[rustfmt::skip]
        run_program("cryptsetup", &[
            "luksFormat", "--batch-mode", "--type", "luks2", "--uuid", uuid, "--label", &format!("mlem-vm-{name}"),
            "--pbkdf", "argon2id", "--pbkdf-memory", "65536", "--pbkdf-parallel", "1", "--pbkdf-force-iterations", "4",
            "--key-file=/tmp/key", &disk,
        ])?;
        if let Some(pcrs) = pcrs {
            seal(name, &disk, pcrs)?;
        }
    }
    Ok(())
}

/// Seals the disk to the TPM, as a machine whose disk only the TPM opens:
/// with the PCRs `pcrs`, a recovery key, and no passphrase any more.
fn seal(name: &str, disk: &str, pcrs: &str) -> Result<()> {
    // The kernel's driver is built in, and has found QEMU's TPM by now, or soon.
    let tpm = Path::new("/dev/tpmrm0");
    for _ in 0..50 {
        if tpm.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    // No udev here to say which TPM there is: it is named.
    #[rustfmt::skip]
    run_program("systemd-cryptenroll", &[
        "--unlock-key-file=/tmp/key", "--tpm2-device=/dev/tpmrm0", &format!("--tpm2-pcrs={pcrs}"), disk,
    ])?;
    let output = Command::new("systemd-cryptenroll")
        .args(["--unlock-key-file=/tmp/key", "--recovery-key", "--wipe-slot=password", disk])
        .env("DM_DISABLE_UDEV", "1")
        .output()
        .context("starting systemd-cryptenroll")?;
    if !output.status.success() {
        bail!("enrolling a recovery key for {name} failed: {}", String::from_utf8_lossy(&output.stderr));
    }
    // Alone on its standard output.
    let key = String::from_utf8(output.stdout).context("a recovery key that is not text")?;
    let key = key.trim();
    if key.is_empty() || key.contains(char::is_whitespace) {
        bail!("systemd-cryptenroll gave {name} no recovery key: {key:?}");
    }
    eprintln!("mlem-vm-init: recovery key {name} {key}");
    Ok(())
}

/// The folders every root has, the links of a merged `/usr`, and the files
/// of the skeleton.
fn write_root(skeleton: &Path, root: &Path) -> Result<()> {
    // /var/log as on a real machine: Plymouth's boot log is opened there
    // before systemd-tmpfiles makes it, and plymouthd dumps core at quit
    // when it could not be (cargo xtask record).
    let dirs =
        ["usr", "dev", "proc", "sys", "run", "tmp", "var", "var/log", "var/lib", "home", "root", "mnt", "share", "out"];
    for dir in dirs {
        fs::create_dir(root.join(dir)).with_context(|| format!("creating /{dir}"))?;
    }
    fs::set_permissions(root.join("tmp"), Permissions::from_mode(0o1777))?;
    fs::set_permissions(root.join("root"), Permissions::from_mode(0o700))?;
    for (link, target) in [("bin", "usr/bin"), ("sbin", "usr/bin"), ("lib", "usr/lib"), ("lib64", "usr/lib")] {
        symlink(target, root.join(link)).with_context(|| format!("linking /{link}"))?;
    }
    copy_tree(skeleton, root)?;
    // Git does not keep these.
    for name in ["etc/shadow", "etc/gshadow"] {
        fs::set_permissions(root.join(name), Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Loads every module in `dir`, in the order of the file names.
fn load_modules(dir: &Path) -> Result<()> {
    let mut paths = fs::read_dir(dir)?.map(|entry| Ok(entry?.path())).collect::<Result<Vec<_>>>()?;
    paths.sort();
    for path in paths {
        init_module(&fs::read(&path)?, c"").with_context(|| format!("loading {}", path.display()))?;
    }
    Ok(())
}

/// Mounts the folder QEMU shares as `tag` on the directory of that name.
fn mount_9p(tag: &str, flags: MountFlags) -> Result<()> {
    let options: &CStr = c"trans=virtio,version=9p2000.L,msize=262144";
    mount(tag, format!("/{tag}"), "9p", flags, options).with_context(|| format!("mounting /{tag}"))
}

fn run_program(program: &str, args: &[&str]) -> Result<()> {
    // Without udev, libdevmapper makes its device nodes itself.
    let status = Command::new(program)
        .args(args)
        .env("DM_DISABLE_UDEV", "1")
        .status()
        .with_context(|| format!("starting {program}"))?;
    if !status.success() {
        bail!("`{program} {}` failed ({status})", args.join(" "));
    }
    Ok(())
}

/// Copies files, folders and links into `to`, which may exist. Root owns
/// the copies.
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    for entry in fs::read_dir(from).with_context(|| format!("listing {}", from.display()))? {
        let entry = entry?;
        let (path, to) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&path, &to)?;
        } else if kind.is_symlink() {
            symlink(fs::read_link(&path)?, &to)?;
        } else {
            fs::copy(&path, &to).with_context(|| format!("copying {}", path.display()))?;
        }
    }
    Ok(())
}
