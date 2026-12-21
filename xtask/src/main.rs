//! `cargo xtask`: run Mlem in a virtual machine, and check the code.
//!
//! ```text
//! cargo xtask vm    [--shell] [--window] [--no-catnip] [--gpu DEVICE] [--film] [--fresh] [--theme NAME]
//! cargo xtask probe [--gpu DEVICE…] [QUESTION…]
//! cargo xtask test  [--gpu DEVICE] [--theme NAME…] [SCENARIO…]
//! cargo xtask record
//! cargo xtask golden [--update]
//! cargo xtask lint
//! cargo xtask deps
//! cargo xtask size
//! cargo xtask dist
//! ```

#![forbid(unsafe_code)]

mod chain;
mod cpio;
mod deps;
mod dist;
mod esp;
mod golden;
mod initramfs;
mod kernel;
mod lines;
mod paths;
mod probe;
mod record;
mod scenarios;
mod setup;
mod size;
mod vm;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, ValueEnum};

#[derive(Debug, Parser)]
#[command(name = "cargo xtask", about = "Run Mlem in a virtual machine, and check the code")]
enum Cli {
    /// Boot the test VM: OVMF, Catnip, this computer's kernel, and an
    /// encrypted disk whose passphrase is `mlem`.
    ///
    /// Nothing is installed and nothing outside the target folder is
    /// written. The VM formats its disk on its first boot. What the VM
    /// writes to /out is in target/vm/out, and without --shell its serial
    /// port is in target/vm/serial.log.
    Vm(VmArgs),
    /// Answer the questions of docs/design/README.md, "What has to be
    /// tried first", in the VM: one boot for each question and graphics card.
    ///
    /// Each boot leaves its files in target/vm/probe/QUESTION-CARD.
    Probe(ProbeArgs),
    /// Run the scenarios of docs/development/testing.md that Mlem passes so
    /// far, in the VM: one boot for each, filmed, but `stall` and
    /// `hundred-boots`, which boot many times.
    ///
    /// Each boot leaves its files in target/vm/test/SCENARIO, with the film
    /// when it failed; report.txt there has all of it.
    Test(TestArgs),
    /// Record what systemd, the plymouth command and Plymouth's daemon send
    /// each other during a boot of the VM with Plymouth, into
    /// tests/recordings/plymouth.
    ///
    /// Plymouth comes from this computer, which must have it installed.
    Record,
    /// Draw the bridge frames and compare them with the pictures in
    /// tests/golden, and Catnip's handoff frames with Mlem's, pixel for
    /// pixel.
    Golden {
        /// Draw the pictures in tests/golden anew, when they are meant to change.
        #[arg(long)]
        update: bool,
    },
    /// rustfmt check, Clippy (warnings denied), `deps`, and no absolute
    /// path in mlemd.
    Lint,
    /// Build this computer's initramfs without a splash, with Plymouth and
    /// with Mlem, as a normal user, and compare what each hook adds.
    Size,
    /// Check that nothing but a short list of crates ends up in mlemd.
    Deps,
    /// Build what the packages install, and lay it out in target/dist.
    ///
    /// packaging/PKGBUILD makes packages of it.
    Dist,
}

#[derive(Debug, Args)]
struct VmArgs {
    /// A root shell in this terminal, after the passphrase has been typed
    /// here. Leaving the shell ends the VM.
    #[arg(long)]
    shell: bool,
    /// The VM's screen in a window. This is the default without --shell.
    #[arg(long)]
    window: bool,
    /// Let OVMF start the kernel, without Catnip.
    #[arg(long)]
    no_catnip: bool,
    /// The VM's graphics card.
    #[arg(long, value_enum, default_value_t = Gpu::VirtioVga)]
    gpu: Gpu,
    /// Film the screen from power-on, and keep each picture in target/vm/film.
    #[arg(long)]
    film: bool,
    /// Format the disk again first.
    #[arg(long)]
    fresh: bool,
    /// More for the kernel's command line, such as `systemd.log_level=debug`.
    #[arg(long, value_name = "ARGUMENTS")]
    append: Option<String>,
    /// The theme: a folder of `themes`, a two-step theme of this
    /// computer's Plymouth (converted by `mlem import-plymouth`), `default`
    /// (built into the renderer), or `plain` for no renderer at all.
    #[arg(long, value_name = "NAME", default_value = "default")]
    theme: String,
}

#[derive(Debug, Args)]
struct ProbeArgs {
    /// The graphics cards to try [default: all those the camera can see].
    #[arg(long, value_enum)]
    gpu: Vec<Gpu>,
    /// The questions to answer [default: all].
    #[arg(value_enum)]
    questions: Vec<probe::Question>,
}

#[derive(Debug, Args)]
struct TestArgs {
    /// The graphics card, for all but no-gpu.
    #[arg(long, value_enum, default_value_t = Gpu::VirtioVga)]
    gpu: Gpu,
    /// The themes to run them with, each in turn, as `vm --theme`
    /// [default: default].
    #[arg(long, value_name = "NAME")]
    theme: Vec<String>,
    /// The scenarios to run [default: all].
    #[arg(value_enum)]
    scenarios: Vec<scenarios::Scenario>,
}

/// The VM's graphics card. Each takes over from `simpledrm` differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Gpu {
    /// virtio-gpu with a VGA mode for the firmware, drawn by QEMU.
    VirtioVga,
    /// QEMU's standard VGA card, which Linux's `bochs` driver drives.
    Bochs,
    /// QXL, as in older virtual machines.
    Qxl,
    /// virtio-gpu drawn with OpenGL by this computer's GPU. The camera
    /// cannot see it.
    VirtioVgaGl,
    /// No graphics card at all: the console is a VT without a screen.
    None,
}

impl Gpu {
    /// The cards whose picture QMP's `screendump` can read.
    pub const FILMED: [Self; 3] = [Self::VirtioVga, Self::Bochs, Self::Qxl];

    pub fn name(self) -> &'static str {
        match self {
            Self::VirtioVga => "virtio-vga",
            Self::Bochs => "bochs",
            Self::Qxl => "qxl",
            Self::VirtioVgaGl => "virtio-vga-gl",
            Self::None => "none",
        }
    }

    /// The kernel's module for it, which takes over from `simpledrm`.
    pub fn driver(self) -> &'static str {
        match self {
            Self::VirtioVga | Self::VirtioVgaGl => "virtio_gpu",
            Self::Bochs => "bochs",
            Self::Qxl => "qxl",
            Self::None => "",
        }
    }
}

fn main() -> ExitCode {
    let result = match Cli::parse() {
        Cli::Vm(args) => vm::run(&args),
        Cli::Probe(args) => probe::run(&args),
        Cli::Test(args) => scenarios::run(&args),
        Cli::Record => record::run(),
        Cli::Golden { update } => golden::run(update),
        Cli::Size => size::run(),
        Cli::Lint => lint(),
        Cli::Deps => deps::check(),
        Cli::Dist => dist::run(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xtask: error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn lint() -> Result<()> {
    cargo(&["fmt", "--all", "--check"])?;
    cargo(&["clippy", "--workspace", "--all-targets", "--", "-D", "warnings"])?;
    deps::check()?;
    paths::check()
}

/// The workspace root (the parent of `xtask/`).
fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("xtask lives inside the workspace")
}

fn target_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| root().join("target"), |dir| root().join(dir))
}

/// The same cargo that runs xtask, in the workspace root.
fn cargo_command(args: &[&str]) -> Command {
    let mut cmd = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cmd.args(args).current_dir(root());
    cmd
}

/// Runs `cargo <args>`, failing on a non-zero exit.
fn cargo(args: &[&str]) -> Result<()> {
    eprintln!("xtask: cargo {}", args.join(" "));
    let status = cargo_command(args).status().context("running cargo")?;
    if !status.success() {
        bail!("`cargo {}` failed ({status})", args.join(" "));
    }
    Ok(())
}

/// Runs a program, failing on a non-zero exit with what it said.
fn run(cmd: &mut Command) -> Result<()> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let out = cmd.output().with_context(|| format!("starting {program}"))?;
    if !out.status.success() {
        let said = [out.stderr, out.stdout].concat();
        bail!("{program} failed ({}): {}", out.status, String::from_utf8_lossy(&said).trim());
    }
    Ok(())
}
