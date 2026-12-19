//! The `mlem` command, which answers as `plymouth` too
//! (docs/design/compatibility.md, "The `plymouth` command"). M1 writes
//! `mlem bundle`; M2 adds the settings, `mlem check`, `mlem quit`,
//! `mlem wait` and the `plymouth` name.

#![forbid(unsafe_code)]

mod bundle;
mod plymouth;
mod settings;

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
    /// Say what is wrong with /etc/mlem/mlem.toml and /etc/mlem/mlem.d/*.toml,
    /// with the line and column. Fails if there is an error, not if there
    /// are only warnings.
    Check {
        /// Read the settings from this root's /etc.
        #[arg(long, default_value = "/")]
        root: PathBuf,
    },
    /// Tell mlemd to leave, as `plymouth quit` does: the console comes back,
    /// unless a display manager has taken over.
    Quit {
        /// Leave Mlem's last picture on screen, for the display manager.
        #[arg(long)]
        retain_splash: bool,
        /// Wait this many seconds first.
        #[arg(long, value_name = "SECONDS", default_value_t = 0)]
        after: u64,
    },
    /// Wait until mlemd has left, as `plymouth --wait` does.
    Wait,
    /// Make the bundle for the initramfs: the settings, the keymap of
    /// /etc/vconsole.conf and the Compose table of /etc/locale.conf. It
    /// never fails: what cannot be had is left out, or has its default, and
    /// is said.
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
    let arguments: Vec<String> = std::env::args().collect();
    let name = arguments.first().map(|name| name.rsplit('/').next().unwrap_or(name)).unwrap_or_default();
    if name == "plymouth" {
        return plymouth::command(&arguments[1..]);
    }
    if name == "plymouth-set-default-theme" {
        eprintln!("plymouth-set-default-theme: Mlem has its own themes: see `mlem theme apply`");
        return ExitCode::FAILURE;
    }
    match Cli::parse().command {
        Command::Check { root } => settings::check(&root),
        Command::Quit { retain_splash, after } => plymouth::quit(retain_splash, after),
        Command::Wait => plymouth::wait(),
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
