//! The `mlem` command, which answers as `plymouth` too
//! (docs/design/compatibility.md, "The `plymouth` command"). M1 writes
//! `mlem bundle`; M2 adds the settings, `mlem check`, `mlem quit`,
//! `mlem wait` and the `plymouth` name; M3 the bridge frame's pictures in
//! the bundle and `mlem doctor`; M5 `mlem save`, and the state of earlier
//! boots in the bundle; M6 `mlem import-plymouth`; M7 `mlem log`, `mlem
//! apply` and `mlem theme`, and the rest of `mlem doctor`.

#![forbid(unsafe_code)]

mod apply;
mod bundle;
mod doctor;
mod handoff;
mod import;
mod log;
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
    /// the initramfs's hooks and images, the units, the settings, the
    /// theme, the keyboard, and how this boot went. Changes nothing.
    Doctor {
        /// The ESP, if not found among /efi, /boot and /boot/efi.
        #[arg(long)]
        esp: Option<PathBuf>,
    },
    /// Check the settings, then make every initramfs anew with the generator
    /// that is installed: `mkinitcpio -P`, or `dracut --regenerate-all`.
    /// Mlem reads its settings, theme and keymap only then. Root's to run.
    Apply,
    /// The themes that are installed, or another one for the next boots.
    Theme {
        #[command(subcommand)]
        command: ThemeCommand,
    },
    /// Show one boot of Mlem from the journal: the bridge frame, the cards,
    /// the prompts and how long each took, the handoff and who asked for
    /// it, and every warning and error. Never what was typed.
    Log {
        /// The boot, as journalctl counts them: 0 is this one, -1 the one
        /// before.
        #[arg(long, default_value = "0", allow_hyphen_values = true)]
        boot: String,
        /// Read `journalctl --output=json` from this file instead.
        #[arg(long, value_name = "FILE")]
        file: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
enum ThemeCommand {
    /// The installed themes. A star marks the one mlem.toml names.
    List,
    /// Name this theme in /etc/mlem/mlem.toml, once it compiles, then make
    /// the initramfs anew as `mlem apply` does. Root's to run.
    Apply {
        /// An installed theme, `default`, or `plain` for none.
        name: String,
        /// Change mlem.toml, and leave the initramfs as it is.
        #[arg(long)]
        no_initramfs: bool,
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
        Command::Log { boot, file } => log::run(&boot, file.as_deref()),
        Command::Apply => apply::apply(),
        Command::Theme { command: ThemeCommand::List } => apply::list(),
        Command::Theme { command: ThemeCommand::Apply { name, no_initramfs } } => apply::theme(&name, !no_initramfs),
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
