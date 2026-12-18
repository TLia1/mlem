//! The probes of `cargo xtask probe`: small programs that try the questions
//! of docs/design/README.md, "What has to be tried first", in the test VM.
//!
//! `mlem-vm-probe.service` starts this early in the initramfs, as
//! `mlem.service` will start `mlemd`, with the probe's name on the kernel's
//! command line (`mlem.vm.probe=NAME`). It talks to xtask through the VM's
//! port `mlem.probe`, a line at a time:
//!
//! ```text
//! fact NAME: TEXT          what it found
//! step NAME                waits for xtask's "go", which has looked at the screen meanwhile
//! asked MESSAGE            systemd asks for a passphrase, which xtask types
//! done                     the end of the probe
//! ```
//!
//! xtask decides the answers, from these lines, the camera's film and the
//! monitor's log. The probe is static, so that it can go on after the switch
//! to the real root, when the initramfs's libraries are gone.

mod card;
mod plymouth;
mod port;
mod renderer;
mod sysrq;
mod takeover;

use std::fs::{self, File};
use std::os::unix::net::UnixDatagram;
use std::path::Path;
use std::process::{Command, ExitCode};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use rustix::fs::{AtFlags, Mode, OFlags};

use crate::port::Port;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    // Run again by itself, to draw in a process that then exits (card.rs).
    if args.get(1).is_some_and(|arg| arg == "paint") {
        return match card::paint_and_leave(&args[2..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                println!("fact paint failed: {e:#}");
                ExitCode::FAILURE
            }
        };
    }
    let port = match Port::open() {
        Ok(port) => port,
        Err(e) => {
            eprintln!("mlem-vm-probes: {e:#}");
            notify_ready();
            return ExitCode::FAILURE;
        }
    };
    if let Err(e) = run(&port) {
        port.say(&format!("fact error: {e:#}"));
        notify_ready();
    }
    port.say("done");
    // Some probes are about what happens to this process later.
    loop {
        thread::sleep(Duration::from_secs(3600));
    }
}

fn run(port: &Port) -> Result<()> {
    let cmdline = fs::read_to_string("/proc/cmdline")?;
    let probe = cmdline
        .split_whitespace()
        .find_map(|arg| arg.strip_prefix("mlem.vm.probe="))
        .context("no mlem.vm.probe= on the command line")?
        .to_owned();
    port.say(&format!("fact user space: probe {probe} started"));
    // So that xtask can tell when the kernel started on its own clock.
    let clock = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    port.say(&format!("clock {}.{:09}", clock.tv_sec, clock.tv_nsec));
    // Opening a card and closing it may change the screen, which is what
    // the picture probe looks at: it opens them between two steps.
    facts(port, probe != "picture");
    watch_for_questions(port.clone());
    match probe.as_str() {
        "picture" => {
            // The boot waits, so that the screen has only what the kernel left.
            let result = picture(port);
            notify_ready();
            result
        }
        "switch-root" | "efivarfs" => {
            notify_ready();
            if probe == "switch-root" {
                switch_root(port)?;
            }
            Ok(())
        }
        "takeover" => {
            // The boot waits until the screen is the probe's alone: no
            // passphrase prompt on it meanwhile.
            let result = takeover::run(port);
            notify_ready();
            result
        }
        "renderer" => {
            let result = renderer::run(port);
            notify_ready();
            result
        }
        "sysrq" => {
            let result = sysrq::run(port);
            notify_ready();
            result
        }
        "plymouth" | "plymouth-pid" => plymouth::run(port, probe == "plymouth-pid"),
        _ => {
            notify_ready();
            bail!("there is no probe {probe}")
        }
    }
}

/// The picture as the kernel left it, then after each card has been opened
/// and closed again.
fn picture(port: &Port) -> Result<()> {
    port.step("untouched")?;
    for card in card::list() {
        port.say(&format!("fact card: {card}"));
    }
    port.step("cards-closed")
}

/// What every probe finds at its start: the answer to the question about
/// `efivarfs`, the firmware's logo, and the cards there are.
fn facts(port: &Port, cards: bool) {
    let mounts = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let efivarfs = mounts.lines().find(|line| line.split(" - ").nth(1).is_some_and(|fs| fs.starts_with("efivarfs ")));
    match efivarfs {
        Some(line) => port.say(&format!("fact efivarfs: mounted at {}", line.split(' ').nth(4).unwrap_or("?"))),
        None => port.say("fact efivarfs: not mounted"),
    }
    let variables = fs::read_dir("/sys/firmware/efi/efivars").map(|dir| dir.count()).unwrap_or(0);
    port.say(&format!("fact efi variables: {variables}"));
    let bgrt = Path::new("/sys/firmware/acpi/bgrt");
    if bgrt.is_dir() {
        let read =
            |name: &str| fs::read_to_string(bgrt.join(name)).map_or("?".to_owned(), |text| text.trim().to_owned());
        let size = fs::metadata(bgrt.join("image")).map_or(0, |meta| meta.len());
        port.say(&format!(
            "fact bgrt: status {} offset {},{} type {} version {}, an image of {size} bytes",
            read("status"),
            read("xoffset"),
            read("yoffset"),
            read("type"),
            read("version")
        ));
    } else {
        port.say("fact bgrt: none");
    }
    if cards {
        for card in card::list() {
            port.say(&format!("fact card: {card}"));
        }
    }
}

/// Says `asked` for each password request of systemd's (docs/design/unlocking.md),
/// so that xtask can type the passphrase.
fn watch_for_questions(port: Port) {
    thread::spawn(move || {
        let mut asked = Vec::new();
        loop {
            if let Ok(dir) = fs::read_dir("/run/systemd/ask-password") {
                for entry in dir.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with("ask.") && !asked.contains(&name) {
                        let text = fs::read_to_string(entry.path()).unwrap_or_default();
                        let message = text.lines().find_map(|line| line.strip_prefix("Message=")).unwrap_or("?");
                        port.say(&format!("asked {message}"));
                        asked.push(name);
                    }
                }
            }
            thread::sleep(Duration::from_millis(20));
        }
    });
}

/// Does this process, started as `@mlem-vm-probes` by a unit with
/// `IgnoreOnIsolate=yes`, live on in the real root, and its unit with it?
///
/// After the switch, `/proc` is no longer in this process's root, which
/// stays the emptied initramfs: it reads it through a descriptor opened
/// before, as `mlemd` will (docs/design/architecture.md, "Across the switch
/// to the real root").
fn switch_root(port: &Port) -> Result<()> {
    let proc = File::open("/proc").context("opening /proc")?;
    let exists = |path: &str| rustix::fs::statat(&proc, path, AtFlags::empty()).is_ok();
    let start = Instant::now();
    // The initramfs has this file, the real root does not.
    while exists("1/root/etc/initrd-release") {
        if start.elapsed() > Duration::from_secs(120) {
            bail!("no switch to the real root within 2 minutes");
        }
        thread::sleep(Duration::from_millis(20));
    }
    port.say("fact switched: PID 1's root is the real root, and this process lives on");
    // systemd may still be busy with the switch.
    thread::sleep(Duration::from_secs(2));
    let own = rustix::fs::readlinkat(&proc, "self/root", Vec::new()).map(|path| path.to_string_lossy().into_owned());
    let gone = !Path::new("/usr/lib/mlem-vm/mlem-vm-probes").exists();
    port.say(&format!("fact own root: {}, the initramfs's files are gone: {gone}", own.unwrap_or_default()));
    // systemctl from the real root, from this process moved there.
    let real = rustix::fs::openat(&proc, "1/root", OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?;
    rustix::process::fchdir(&real).context("going to the real root")?;
    std::os::unix::fs::chroot(".").context("making the real root this process's")?;
    std::env::set_current_dir("/")?;
    let out = Command::new("/usr/bin/systemctl")
        .args(["show", "mlem-vm-probe.service", "--property=LoadState,ActiveState,SubState,MainPID,FragmentPath"])
        .output()
        .context("running systemctl in the real root")?;
    let said = String::from_utf8_lossy(&out.stdout).trim().replace('\n', ", ");
    port.say(&format!("fact unit after the switch: {said}; this process is {}", std::process::id()));
    Ok(())
}

/// Tells systemd that the unit has started (`Type=notify`).
pub fn notify_ready() {
    let Some(path) = std::env::var_os("NOTIFY_SOCKET") else { return };
    if let Ok(socket) = UnixDatagram::unbound() {
        let _ = socket.send_to(b"READY=1", path);
    }
}
