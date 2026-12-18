//! The VM's ESP: a GPT disk image with one FAT32 partition, as on a real
//! machine, made with `sfdisk` and mtools, without root or loop devices.
//!
//! ```text
//! /EFI/BOOT/BOOTX64.EFI       Catnip, where OVMF looks with empty variables
//! /EFI/catnip/catnipx64.efi   Catnip, where it is installed
//! /EFI/catnip/catnip.toml     tests/vm/esp's, with an entry for the kernel
//! /vmlinuz-linux              this computer's kernel
//! /initramfs-linux.img        from mkinitcpio
//! ```

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

use crate::run;

const MIB: u64 = 1 << 20;
/// Enough for the kernel and an initramfs with every GPU driver of the VM.
/// The file is sparse.
const PARTITION: u64 = 256 * MIB;
/// The partition starts after 1 MiB, and the backup GPT takes the last 33
/// sectors.
const OFFSET: u64 = MIB;
/// Fixed, so that `LoaderDevicePartUUID` is the same at every boot.
pub const PARTUUID: &str = "6d6c656d-766d-4000-8000-000000000e5b";

/// A file for the ESP: its path there, with `/`, and where it is now.
pub type EspFile = (String, PathBuf);

pub fn write(image: &Path, files: &[EspFile]) -> Result<()> {
    let _ = fs::remove_file(image);
    File::create(image)?.set_len(OFFSET + PARTITION + MIB).with_context(|| format!("making {}", image.display()))?;
    let table = format!(
        "label: gpt\nunit: sectors\nfirst-lba: 2048\nstart=2048, size={}, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, \
         uuid={PARTUUID}, name=\"EFI System Partition\"\n",
        PARTITION / 512
    );
    let mut sfdisk = Command::new("sfdisk")
        .args(["--quiet", "--no-reread", "--no-tell-kernel"])
        .arg(image)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .context("starting sfdisk")?;
    sfdisk.stdin.take().expect("piped").write_all(table.as_bytes())?;
    if !sfdisk.wait()?.success() {
        bail!("sfdisk could not write the ESP's partition table");
    }

    let at = format!("{}@@{OFFSET}", image.display());
    let total = (PARTITION / 512).to_string();
    run(mtools("mformat").args(["-i", &at, "-F", "-T", &total, "-v", "MLEM_ESP", "::"]))?;
    let mut made = Vec::new();
    for (to, _) in files {
        let mut dir = String::new();
        for part in to
            .split('/')
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .split_last()
            .map_or(&[][..], |(_, dirs)| dirs)
        {
            dir = format!("{dir}/{part}");
            if !made.contains(&dir) {
                run(mtools("mmd").args(["-i", &at, &format!("::{dir}")]))?;
                made.push(dir.clone());
            }
        }
    }
    for (to, from) in files {
        run(mtools("mcopy").args(["-i", &at]).arg(from).arg(format!("::/{}", to.trim_start_matches('/'))))?;
    }
    Ok(())
}

fn mtools(program: &str) -> Command {
    let mut cmd = Command::new(program);
    // Neither the user's ~/.mtoolsrc nor its checks of the geometry, which a
    // partition in an image does not have.
    cmd.env("MTOOLSRC", "/dev/null").env("MTOOLS_SKIP_CHECK", "1");
    cmd
}
