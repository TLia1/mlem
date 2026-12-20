//! The VM's initramfs, from `mkinitcpio` and this computer's files, made as
//! a normal user with a configuration of its own (docs/development/testing.md,
//! "The test VM").
//!
//! Besides systemd and what unlocks the disk, it holds Mlem from its
//! package's hook, `packaging/initcpio`, with the run's programs in the
//! place of the package's, and the VM's own hook, `tests/vm/initcpio`: the
//! monitor, the probes and the scenarios, with their units. Each of those
//! starts only when the command line asks for it. The hook's bundle is
//! replaced: each run adds its own (xtask/src/vm.rs).
//!
//! `cargo xtask record` boots another one, with Plymouth's hook in Mlem's
//! place, as this computer has it installed.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use anyhow::{Context, Result, bail};

use crate::kernel::Kernel;
use crate::root;
use crate::setup::PACKAGED_UNITS;

/// Mlem's mkinitcpio hook, as the package installs it in /usr/lib/initcpio.
const PACKAGED_HOOK: &str = "packaging/initcpio";
use crate::vm::{STATIC_PROGRAMS, Splash, mlem_programs, static_programs};

/// `9p` and its transport, because `/usr` is the host's (`mount.usr=`).
/// The graphics drivers that `--gpu` picks, as the `kms` hook would add
/// them on a real machine. `virtio_input` for the keyboard that QMP types on.
const MODULES: &str = "9p 9pnet_virtio virtio_input virtio_gpu bochs qxl dm_crypt";

/// `sd-encrypt` for systemd's console agent and `systemd-cryptsetup`.
/// Without `block` and `keyboard`, which add the drivers of every disk
/// and keyboard there is: the VM's are built into the kernel, or above.
const HOOKS: &str = "base systemd sd-encrypt filesystems";

pub fn build(dir: &Path, kernel: &Kernel, splash: Splash) -> Result<PathBuf> {
    let programs = static_programs()?;
    let mlem = mlem_programs()?;
    let (name, splash_hook) = match splash {
        Splash::Mlem => ("initramfs", "mlem "),
        Splash::Plymouth => ("initramfs-plymouth", "plymouth "),
    };
    let image = dir.join(format!("{name}.img"));
    let config = format!(
        "# Written by cargo xtask vm (xtask/src/initramfs.rs) for the test VM.\n\
         MODULES=({MODULES})\nBINARIES=()\nFILES=()\nHOOKS=({HOOKS} {splash_hook}mlem-vm)\n"
    );
    let config_path = dir.join(format!("{name}.conf"));
    let hooks = root().join("tests/vm/initcpio");
    let units = root().join(PACKAGED_UNITS);
    let packaged = root().join(PACKAGED_HOOK);
    let lib = mlem_lib(dir, &mlem, &programs)?;
    let mlem_hooks = packaged_hook(dir, &mlem, &lib, &units)?;
    let stamp = format!(
        "{config}{}\n{:?}\n",
        kernel.version(),
        newest(&programs, &[&hooks, &mlem.join("mlemd"), &mlem.join("mlem"), &units, &packaged])?
    );
    let stamp_path = dir.join(format!("{name}.stamp"));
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
        // Mlem's, the VM's, then this computer's. Not /etc/initcpio: the VM
        // is not this computer.
        .arg("--hookdir")
        .arg(&mlem_hooks)
        .arg("--hookdir")
        .arg(&hooks)
        .args(["--hookdir", "/usr/lib/initcpio"])
        .env("MLEM_VM_PROGRAMS", &programs)
        .env("MLEM_VM_UNITS", hooks.join("units"))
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

/// What the package puts in /usr/lib/mlem: `mlemd` as a package builds it,
/// and the static renderer.
pub fn mlem_lib(dir: &Path, mlem: &Path, programs: &Path) -> Result<PathBuf> {
    let lib = dir.join("lib");
    fs::create_dir_all(&lib)?;
    for (from, name) in [(mlem, "mlemd"), (programs, "mlem-renderer")] {
        let target = lib.join(name);
        let _ = fs::remove_file(&target);
        fs::copy(from.join(name), &target).with_context(|| format!("copying {name}"))?;
    }
    Ok(lib)
}

/// The package's hook, as it is, but for where it finds Mlem: the run's
/// programs and the repository's units.
pub fn packaged_hook(dir: &Path, mlem: &Path, lib: &Path, units: &Path) -> Result<PathBuf> {
    const WHERE: &str = "local mlem=/usr/bin/mlem lib=/usr/lib/mlem units=/usr/lib/systemd/system";
    let hook = fs::read_to_string(root().join(PACKAGED_HOOK).join("install/mlem"))?;
    if !hook.contains(WHERE) {
        bail!("{PACKAGED_HOOK}/install/mlem no longer says {WHERE:?}");
    }
    let here = format!("local mlem={:?} lib={:?} units={:?}", mlem.join("mlem"), lib, units).replace('"', "'");
    let folder = dir.join("initcpio");
    fs::create_dir_all(folder.join("install"))?;
    fs::write(folder.join("install/mlem"), hook.replace(WHERE, &here))?;
    Ok(folder)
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
