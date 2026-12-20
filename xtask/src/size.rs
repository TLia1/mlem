//! `cargo xtask size` (docs/design/rendering.md, "Performance targets"):
//! what Mlem's hook adds to this computer's initramfs, and what Plymouth's
//! adds, built as a normal user with this computer's mkinitcpio settings.
//!
//! Three images: without a splash, with Plymouth's hook from this computer,
//! and with Mlem's hook from `packaging/initcpio` and the programs of this
//! checkout. Each is made twice, compressed as the settings say and not
//! compressed at all. Nothing in /boot is touched.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::initramfs::{mlem_lib, packaged_hook};
use crate::kernel::Kernel;
use crate::setup::PACKAGED_UNITS;
use crate::vm::{mlem_programs, static_programs};
use crate::{root, target_dir};

/// This computer's settings, with the splash in the place of Plymouth's (or
/// after systemd if neither is there), or with none.
fn config(splash: &str) -> String {
    format!(
        "# Written by cargo xtask size (xtask/src/size.rs).\n\
         source /etc/mkinitcpio.conf\n\
         for conf in /etc/mkinitcpio.conf.d/*.conf; do [[ -r $conf ]] && source \"$conf\"; done\n\
         hooks=()\n\
         for hook in \"${{HOOKS[@]}}\"; do\n\
         \x20   [[ $hook == plymouth || $hook == mlem ]] || hooks+=(\"$hook\")\n\
         \x20   [[ $hook == systemd && -n \"{splash}\" ]] && hooks+=({splash})\n\
         done\n\
         HOOKS=(\"${{hooks[@]}}\")\n"
    )
}

pub fn run() -> Result<()> {
    let kernel = Kernel::find()?;
    let dir = target_dir().join("size");
    fs::create_dir_all(&dir)?;
    let programs = static_programs()?;
    let mlem = mlem_programs()?;
    let lib = mlem_lib(&dir, &mlem, &programs)?;
    let mlem_hooks = packaged_hook(&dir, &mlem, &lib, &root().join(PACKAGED_UNITS))?;
    // name, the hook, whether it is compressed
    let mut sizes = Vec::new();
    for (name, splash) in [("none", ""), ("plymouth", "plymouth"), ("mlem", "mlem")] {
        let config_path = dir.join(format!("{name}.conf"));
        fs::write(&config_path, config(splash))?;
        let mut pair = [0_u64; 2];
        for (index, compressed) in [true, false].into_iter().enumerate() {
            let image = dir.join(format!("{name}{}.img", if compressed { "" } else { ".cpio" }));
            build(&kernel, &config_path, &mlem_hooks, &image, compressed)?;
            pair[index] = fs::metadata(&image)?.len();
        }
        sizes.push((name, pair));
    }
    let [(_, none), (_, plymouth), (_, mlem_size)] = sizes[..] else { unreachable!("three images") };
    let mib = |bytes: i64| bytes as f64 / f64::from(1 << 20);
    let added = |with: [u64; 2], index: usize| with[index] as i64 - none[index] as i64;
    println!("Kernel {}; this computer's mkinitcpio settings.\n", kernel.version());
    println!("| Image | Compressed | Added | Not compressed | Added |");
    println!("| --- | --- | --- | --- | --- |");
    for (name, with) in &sizes {
        println!(
            "| {name} | {:.1} MiB | {:+.1} MiB | {:.1} MiB | {:+.1} MiB |",
            mib(with[0] as i64),
            mib(added(*with, 0)),
            mib(with[1] as i64),
            mib(added(*with, 1)),
        );
    }
    println!();
    for program in ["mlemd", "mlem-renderer"] {
        let size = fs::metadata(lib.join(program))?.len();
        println!("{program}: {:.1} MiB, not compressed", mib(size as i64));
    }
    let (ours, theirs) = (added(mlem_size, 0), added(plymouth, 0));
    let verdict = if ours <= theirs { "no more than" } else { "more than" };
    println!(
        "\nMlem adds {:.1} MiB compressed, {verdict} Plymouth's {:.1} MiB ({:.2} times).",
        mib(ours),
        mib(theirs),
        ours as f64 / theirs.max(1) as f64
    );
    Ok(())
}

fn build(kernel: &Kernel, config: &Path, mlem_hooks: &Path, image: &PathBuf, compressed: bool) -> Result<()> {
    eprintln!("xtask: mkinitcpio {}", image.display());
    let mut cmd = Command::new("mkinitcpio");
    cmd.arg("--config").arg(config);
    cmd.args(["--kernel", kernel.version(), "--nopost", "--nocolor"]);
    if !compressed {
        cmd.args(["--compress", "cat"]);
    }
    cmd.arg("--generate").arg(image);
    cmd.arg("--hookdir").arg(mlem_hooks).args(["--hookdir", "/usr/lib/initcpio"]);
    let out = cmd.output().context("starting mkinitcpio")?;
    let said = String::from_utf8_lossy(&out.stderr).into_owned() + &String::from_utf8_lossy(&out.stdout);
    if !out.status.success() || !image.is_file() {
        bail!("mkinitcpio failed ({}):\n{}", out.status, said.trim());
    }
    // A normal user cannot read everything a hook wants: say so, since the
    // image then lacks it.
    for line in said.lines().filter(|line| line.contains("ERROR") || line.contains("WARNING: mlem")) {
        eprintln!("xtask: {}: {}", image.file_name().unwrap_or_default().to_string_lossy(), line.trim());
    }
    Ok(())
}
