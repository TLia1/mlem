//! The VM's initramfs, from `mkinitcpio` and this computer's files, made as
//! a normal user with a configuration of its own (docs/development/testing.md,
//! "The test VM").
//!
//! Besides systemd and what unlocks the disk, it holds Mlem as its hook
//! would add it, and the VM's own hook, `tests/vm/initcpio`: the monitor,
//! the probes and the scenarios, with their units. Each of those starts only
//! when the command line asks for it. The bundle is not in it: each run adds
//! its own (xtask/src/vm.rs).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use anyhow::{Context, Result, bail};

use crate::kernel::Kernel;
use crate::root;
use crate::setup::PACKAGED_UNITS;
use crate::vm::{STATIC_PROGRAMS, mlem_programs, static_programs};

/// `9p` and its transport, because `/usr` is the host's (`mount.usr=`).
/// The graphics drivers that `--gpu` picks, as the `kms` hook would add
/// them on a real machine. `virtio_input` for the keyboard that QMP types on.
const MODULES: &str = "9p 9pnet_virtio virtio_input virtio_gpu bochs qxl dm_crypt";

/// `sd-encrypt` for systemd's console agent and `systemd-cryptsetup`.
/// Without `block` and `keyboard`, which add the drivers of every disk
/// and keyboard there is: the VM's are built into the kernel, or above.
const HOOKS: &str = "base systemd sd-encrypt filesystems mlem-vm";

pub fn build(dir: &Path, kernel: &Kernel) -> Result<PathBuf> {
    let programs = static_programs()?;
    let mlemd = mlem_programs()?.join("mlemd");
    let image = dir.join("initramfs.img");
    let config = format!(
        "# Written by cargo xtask vm (xtask/src/initramfs.rs) for the test VM.\n\
         MODULES=({MODULES})\nBINARIES=()\nFILES=()\nHOOKS=({HOOKS})\n"
    );
    let config_path = dir.join("mkinitcpio.conf");
    let hooks = root().join("tests/vm/initcpio");
    let units = root().join(PACKAGED_UNITS);
    let stamp = format!("{config}{}\n{:?}\n", kernel.version(), newest(&programs, &[&hooks, &mlemd, &units])?);
    let stamp_path = dir.join("initramfs.stamp");
    if image.is_file() && fs::read_to_string(&stamp_path).is_ok_and(|made| made == stamp) {
        return Ok(image);
    }
    let _ = fs::remove_file(&stamp_path);
    fs::write(&config_path, config)?;
    eprintln!("xtask: mkinitcpio {}", image.display());
    let out = Command::new("mkinitcpio")
        .arg("--config")
        .arg(&config_path)
        .args(["--kernel", kernel.version(), "--nopost", "--nocolor"])
        .arg("--generate")
        .arg(&image)
        // Ours, then the packaged ones. Not /etc/initcpio: the VM is not
        // this computer.
        .arg("--hookdir")
        .arg(&hooks)
        .args(["--hookdir", "/usr/lib/initcpio"])
        .env("MLEM_VM_PROGRAMS", &programs)
        .env("MLEM_VM_UNITS", hooks.join("units"))
        .env("MLEM_VM_MLEMD", &mlemd)
        .env("MLEM_VM_MLEM_UNITS", &units)
        .output()
        .context("starting mkinitcpio")?;
    // It warns about firmware the VM does not need, and does not fail on
    // a hook that went wrong.
    let said = String::from_utf8_lossy(&out.stderr).into_owned() + &String::from_utf8_lossy(&out.stdout);
    if !out.status.success() || said.contains("ERROR") || !image.is_file() {
        bail!("mkinitcpio failed ({}):\n{}", out.status, said.trim());
    }
    fs::write(&stamp_path, stamp)?;
    Ok(image)
}

/// When the newest of the VM's own files for the initramfs changed.
fn newest(programs: &Path, others: &[&Path]) -> Result<SystemTime> {
    let mut paths: Vec<PathBuf> = STATIC_PROGRAMS.iter().map(|name| programs.join(name)).collect();
    paths.extend(others.iter().map(|path| path.to_path_buf()));
    let mut newest = SystemTime::UNIX_EPOCH;
    while let Some(path) = paths.pop() {
        let meta = fs::metadata(&path).with_context(|| format!("reading {}", path.display()))?;
        newest = newest.max(meta.modified()?);
        if meta.is_dir() {
            for entry in fs::read_dir(&path)? {
                paths.push(entry?.path());
            }
        }
    }
    Ok(newest)
}
