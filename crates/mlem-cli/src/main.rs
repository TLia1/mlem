//! The `mlem` command, which answers as `plymouth` too
//! (docs/design/compatibility.md, "The `plymouth` command"). M1 writes
//! `mlem bundle`; M2 adds the settings, `mlem check`, `mlem quit`,
//! `mlem wait` and the `plymouth` name; M3 the bridge frame's pictures in
//! the bundle and `mlem doctor`; M5 `mlem save`, and the state of earlier
//! boots in the bundle; M6 `mlem import-plymouth`.

#![forbid(unsafe_code)]

mod bundle;
mod doctor;
mod handoff;
mod import;
mod plymouth;
mod save;
mod settings;
mod trying;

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
    /// /etc/vconsole.conf, the Compose table of /etc/locale.conf, and the
    /// pictures Catnip leaves on screen. It never fails: what cannot be
    /// had is left out, or has its default, and is said.
    Bundle {
        /// Read the settings from this root's /etc. The keymaps and Compose
        /// tables are this system's.
        #[arg(long, default_value = "/")]
        root: PathBuf,
        /// Write `bundle` into this folder.
        #[arg(long)]
        out: PathBuf,
        /// Ask this `catnipctl` which pictures Catnip draws at the handoff.
        #[arg(long, default_value = "catnipctl")]
        catnipctl: String,
        /// The ESP Catnip is on, if not the one `catnipctl` finds.
        #[arg(long)]
        esp: Option<PathBuf>,
    },
    /// Add the boot that mlemd left in /run/mlem to the state of earlier
    /// boots, which progress is measured against: mlem-save.service runs
    /// it after each boot. The next `mlem bundle` takes the state along.
    Save {
        /// The boot, as mlemd left it.
        #[arg(long, default_value = save::BOOT)]
        boot: PathBuf,
        /// The state, which keeps the last five boots.
        #[arg(long, default_value = save::STATE)]
        state: PathBuf,
    },
    /// Convert a theme of Plymouth's two-step plugin into one of Mlem's: its
    /// colours, pictures, animations, progress bar and password dialog. What
    /// cannot be converted is said.
    ImportPlymouth {
        /// The theme's name in /usr/share/plymouth/themes, its folder, or
        /// its .plymouth file.
        theme: String,
        /// The folder to write the new theme into, instead of
        /// /etc/mlem/themes/NAME.
        #[arg(long)]
        to: Option<PathBuf>,
        /// Replace a theme that is there already.
        #[arg(long)]
        force: bool,
    },
    /// Run mlemd with a theme on a VT that nobody uses, and play a boot to it:
    /// units, a disk's passphrase ("wrong" is refused, anything else opens
    /// it), and the end, where the VT that was in front comes back.
    /// Ctrl+Alt+Backspace ends it at once. Root's to run.
    Try {
        /// The name of an installed theme, or a theme's folder [default: the
        /// one mlem.toml names]
        theme: Option<String>,
    },
    /// Check what keeps the boot's picture whole and Mlem's place in it:
    /// the kernel's command line, its configuration, the UKIs on the ESP,
    /// and what Catnip and the firmware left this boot.
    Doctor {
        /// The ESP, if not found among /efi, /boot and /boot/efi.
        #[arg(long)]
        esp: Option<PathBuf>,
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
        Command::Doctor { esp } => doctor::run(esp.as_deref()),
        Command::Save { boot, state } => save::run(&boot, &state),
        Command::ImportPlymouth { theme, to, force } => import::run(&theme, to, force),
        Command::Try { theme } => trying::run(theme.as_deref()),
        Command::Bundle { root, out, catnipctl, esp } => {
            let made = bundle::make(&root, &bundle::Catnip { catnipctl, esp });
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
