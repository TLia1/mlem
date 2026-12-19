//! The `mlem` command, which answers as `plymouth` too
//! (docs/design/compatibility.md, "The `plymouth` command"). M1 writes
//! `mlem bundle`; M2 writes the rest.

#![forbid(unsafe_code)]

mod bundle;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(name = "mlem", about = "Mlem, the boot splash")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Make the bundle for the initramfs: the keymap of /etc/vconsole.conf
    /// and the Compose table of /etc/locale.conf. It never fails: what
    /// cannot be had is left out, and said.
    Bundle {
        /// Read the settings from this root's /etc. The keymaps and Compose
        /// tables are this system's.
        #[arg(long, default_value = "/")]
        root: PathBuf,
        /// Write `bundle` into this folder.
        #[arg(long)]
        out: PathBuf,
    },
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Bundle { root, out } => {
            let made = bundle::make(&root);
            for note in &made.notes {
                eprintln!("mlem bundle: {note}");
            }
            let path = out.join("bundle");
            match std::fs::create_dir_all(&out).and_then(|()| std::fs::write(&path, &made.bytes)) {
                Ok(()) => {
                    eprintln!("mlem bundle: {} ({} KiB)", path.display(), made.bytes.len() / 1024);
                    ExitCode::SUCCESS
                }
                // The one thing that stops it: there is nowhere to put it.
                Err(e) => {
                    eprintln!("mlem bundle: cannot write {}: {e}", path.display());
                    ExitCode::FAILURE
                }
            }
        }
    }
}
