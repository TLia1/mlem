//! `cargo xtask probe`: the questions of docs/design/README.md, "What has to
//! be tried first", tried in the test VM (docs/development/milestones.md, M0).
//!
//! Each question boots the VM once for each graphics card it is about, with
//! a probe of `tests/vm/probes` started early in the initramfs, the monitor,
//! and the camera on the host. The probe says what it finds and waits at its
//! steps while xtask looks at the screen. What each boot found is printed,
//! and kept with its film in `target/vm/probe/NAME`; `report.txt` there has
//! all of it.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use mlem_vm_camera::{Camera, Film, Picture};

use crate::kernel::Kernel;
use crate::vm::{self, Screen, Vm};
use crate::{Gpu, ProbeArgs, setup, target_dir};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Question {
    /// Does the boot loader's picture last until user space, through the
    /// EFI stub, simpledrm and the deferred console, with `quiet`?
    Picture,
    /// Commits without a mode-set on simpledrm and on the real driver; does
    /// the real driver keep the picture; does CLOSEFB keep it after exit?
    Takeover,
    /// Does `@` with `IgnoreOnIsolate=yes` carry a process and its unit
    /// across the switch to the real root?
    SwitchRoot,
    /// Is efivarfs mounted when a unit like mlem.service starts?
    Efivarfs,
    /// Does a grab on the keyboard keep Alt+SysRq working?
    Sysrq,
    /// How long does a renderer take to its first frame in the initramfs,
    /// and how much larger does the initramfs get than with Plymouth's hook?
    Renderer,
    /// Does PID 1 send its unit updates to Plymouth's socket without
    /// /run/plymouth/pid?
    Plymouth,
}

const MAGENTA: [u8; 3] = [255, 0, 255];
const CYAN: [u8; 3] = [0, 255, 255];
/// So that the real drivers wait for the probe (takeover.rs in the probes).
const NO_REAL_DRIVER: &str = "modprobe.blacklist=virtio_gpu,bochs,qxl";
/// No fbdev emulation, so no in-kernel DRM client that commits when a driver arrives.
const NO_FBDEV: &str = "drm_kms_helper.fbdev_emulation=0";

/// One boot of the VM for a question.
struct Boot {
    name: String,
    probe: &'static str,
    gpu: Gpu,
    catnip: bool,
    arguments: Vec<String>,
    /// Waits for the real root to save its journal in `out/journal.log`.
    journal: bool,
}

/// What a boot left: the probe's lines with their times, the serial port's,
/// the pictures at each step, and the film.
struct Seen {
    probe: Vec<(Duration, String)>,
    serial: Vec<(Duration, String)>,
    steps: Vec<(String, Duration, Option<Arc<Picture>>)>,
    film: Option<Film>,
}

pub fn run(args: &ProbeArgs) -> Result<()> {
    let questions =
        if args.questions.is_empty() { Question::value_variants().to_vec() } else { args.questions.clone() };
    let gpus = if args.gpu.is_empty() { Gpu::FILMED.to_vec() } else { args.gpu.clone() };
    let dir = target_dir().join("vm/probe");
    fs::create_dir_all(&dir)?;
    let mut report = String::new();
    for &question in &questions {
        for boot in boots(question, &gpus) {
            eprintln!("xtask: probe {}", boot.name);
            let folder = dir.join(&boot.name);
            let mut text = match try_boot(&boot, &folder) {
                Ok(seen) => answer(question, &boot, &seen),
                Err(e) => format!("the boot failed: {e:#}\n"),
            };
            let monitor = fs::read_to_string(folder.join("monitor.log")).unwrap_or_default();
            if !monitor.is_empty() {
                text.push_str("\nThe monitor, in seconds since the kernel started:\n\n```text\n");
                text.push_str(&monitor);
                text.push_str("```\n");
            }
            if boot.journal {
                let journal = fs::read_to_string(folder.join("out/journal.log")).unwrap_or_default();
                let about: Vec<&str> = journal
                    .lines()
                    .filter(|line| !line.contains("ommand line:"))
                    .filter(|line| line.contains("mlem-vm-probe") || line.contains("Try a question"))
                    .collect();
                if !about.is_empty() {
                    text.push_str("\nThe journal about the probe's unit:\n\n```text\n");
                    text.push_str(&about.join("\n"));
                    text.push_str("\n```\n");
                }
            }
            let text = format!("## {}\n\n{text}\n", boot.name);
            eprint!("{text}");
            report.push_str(&text);
            fs::write(dir.join("report.txt"), &report)?;
        }
    }
    if questions.contains(&Question::Renderer) {
        let text = match sizes(&dir.join("sizes")) {
            Ok(text) => text,
            Err(e) => format!("the sizes could not be had: {e:#}\n"),
        };
        let text = format!("## initramfs sizes\n\n{text}\n");
        eprint!("{text}");
        report.push_str(&text);
        fs::write(dir.join("report.txt"), &report)?;
    }
    eprintln!("xtask: all of it is in {}", dir.join("report.txt").display());
    Ok(())
}

fn boots(question: Question, gpus: &[Gpu]) -> Vec<Boot> {
    let boot = |name: String, probe, gpu, catnip, arguments: &[&str]| Boot {
        name,
        probe,
        gpu,
        catnip,
        arguments: arguments.iter().map(|arg| (*arg).to_owned()).collect(),
        journal: matches!(question, Question::SwitchRoot | Question::Plymouth),
    };
    let first = gpus.first().copied().unwrap_or(Gpu::VirtioVga);
    match question {
        Question::Picture => gpus
            .iter()
            .flat_map(|&gpu| {
                [
                    boot(format!("picture-{}", gpu.name()), "picture", gpu, true, &[NO_REAL_DRIVER]),
                    boot(format!("picture-{}-no-catnip", gpu.name()), "picture", gpu, false, &[NO_REAL_DRIVER]),
                ]
            })
            .collect(),
        // Without Catnip, so that the firmware's logo is on screen and a black frame would show. Once more
        // without the kernel's fbdev client, to tell what the driver does from what the client does.
        Question::Takeover => gpus
            .iter()
            .flat_map(|&gpu| {
                let driver = format!("mlem.vm.driver={}", gpu.driver());
                [
                    boot(format!("takeover-{}", gpu.name()), "takeover", gpu, false, &[NO_REAL_DRIVER, &driver]),
                    boot(
                        format!("takeover-{}-no-fbdev", gpu.name()),
                        "takeover",
                        gpu,
                        false,
                        &[NO_REAL_DRIVER, &driver, NO_FBDEV],
                    ),
                ]
            })
            .collect(),
        // Once as a package installs it, in both roots; once as if the real root had no such unit:
        // `systemd.mask=` is for the real root only, `rd.systemd.mask=` would be for the initramfs.
        Question::SwitchRoot => vec![
            boot("switch-root".into(), "switch-root", first, true, &[]),
            boot("switch-root-masked".into(), "switch-root", first, true, &["systemd.mask=mlem-vm-probe.service"]),
        ],
        Question::Efivarfs => vec![boot("efivarfs".into(), "efivarfs", first, true, &[])],
        Question::Sysrq => vec![boot("sysrq".into(), "sysrq", first, true, &[])],
        Question::Renderer => vec![boot("renderer".into(), "renderer", first, true, &[])],
        Question::Plymouth => vec![
            boot("plymouth".into(), "plymouth", first, true, &[]),
            boot("plymouth-pid".into(), "plymouth-pid", first, true, &[]),
        ],
    }
}

fn try_boot(boot: &Boot, dir: &Path) -> Result<Seen> {
    let mut arguments = vec![
        // The probes stand in for Mlem.
        "mlem.enable=0".to_owned(),
        format!("mlem.vm.probe={}", boot.probe),
        "mlem.vm.monitor".to_owned(),
        "systemd.wants=mlem-vm-journal.service".to_owned(),
    ];
    arguments.extend(boot.arguments.iter().cloned());
    let vm = Vm {
        splash: vm::Splash::Mlem,
        screen: Screen::Hidden,
        terminal: false,
        catnip: boot.catnip,
        gpu: boot.gpu,
        arguments,
        probe: true,
        snapshot: true,
        paused: true,
        vconsole: None,
        catnip_settings: String::new(),
        catnip_pictures: true,
        theme: "plain".to_owned(),
        more_disks: &[],
        tpm: false,
    };
    let mut running = vm.prepare(dir, false)?.start()?;
    let filmed = boot.gpu != Gpu::VirtioVgaGl;
    let camera = if filmed { Some(Camera::start(running.qmp.clone(), running.started, dir)?) } else { None };
    running.go()?;
    let probe = running.probe.clone().context("the VM has no probe port")?;
    let mut steps = Vec::new();
    let mut next = 0;
    let result = loop {
        // A probe that is gone says nothing more: once the real root has saved its journal, that is the end.
        let silence = if boot.journal { 30 } else { 150 };
        let Some((index, _, line)) = probe.wait_for(next, Duration::from_secs(silence), |line| Some(line.to_owned()))
        else {
            break Err(anyhow::anyhow!("the probe said nothing more for {silence} s"));
        };
        next = index + 1;
        if line == "done" {
            break Ok(());
        }
        if line.starts_with("asked ") {
            running.qmp.lock().expect("nobody panics with QMP").type_text(&format!("{}\n", setup::PASSPHRASE))?;
        } else if let Some(step) = line.strip_prefix("step ") {
            if step == "ungrabbed" || step == "grabbed" {
                running.qmp.lock().expect("nobody panics with QMP").send_keys(&["alt", "sysrq", "h"])?;
            }
            // Long enough for whatever happened to be on screen, and for the camera to see it. After a painter has
            // left, long enough that a picture that stays is not a picture still on its way out.
            let wait = if step.ends_with("-left") { 3000 } else { 700 };
            thread::sleep(Duration::from_millis(wait));
            let picture = camera.as_ref().and_then(Camera::now).map(|(_, picture)| picture);
            steps.push((step.to_owned(), running.started.elapsed(), picture));
            probe.send("go")?;
        }
    };
    // What the probes about the real root say after `done`.
    thread::sleep(Duration::from_secs(1));
    if boot.journal {
        let journal = dir.join("out/journal.log");
        for _ in 0..100 {
            if journal.exists() {
                // Being written.
                thread::sleep(Duration::from_secs(1));
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
    running.stop()?;
    let film = camera.map(Camera::stop);
    if let Some(film) = &film {
        film.save(&dir.join("film"))?;
    }
    let serial = running.serial.as_ref().map(|lines| lines.all()).unwrap_or_default();
    result?;
    Ok(Seen { probe: probe.all(), serial, steps, film })
}

/// What the boot says about its question: the probe's facts, and what the
/// camera saw.
fn answer(question: Question, boot: &Boot, seen: &Seen) -> String {
    let mut text = String::new();
    for (at, line) in &seen.probe {
        if let Some(fact) = line.strip_prefix("fact ") {
            let _ = writeln!(text, "- {:>7.0} ms  {fact}", at.as_secs_f64() * 1000.0);
        }
    }
    let Some(film) = &seen.film else {
        text.push_str("- The camera cannot see this card.\n");
        return text;
    };
    let fact_time = |prefix: &str| seen.probe.iter().find(|(_, line)| line.starts_with(prefix)).map(|(at, _)| *at);
    let step = |name: &str| seen.steps.iter().find(|(step, _, _)| step == name);
    let is = |name: &str, colour: [u8; 3]| {
        step(name).and_then(|(_, _, picture)| picture.as_ref()).is_some_and(|p| p.is_solid(colour))
    };
    match question {
        Question::Picture => {
            // The probe says how long the kernel has run; the line takes about a millisecond to arrive.
            let kernel = seen.probe.iter().find_map(|(at, line)| {
                let clock = line.strip_prefix("clock ")?.parse::<f64>().ok()?;
                at.checked_sub(Duration::from_secs_f64(clock))
            });
            // Catnip says when it hands over. Without it, the picture is the firmware's, and the kernel's start is
            // the latest time the firmware could have drawn.
            let handed = if boot.catnip {
                seen.serial.iter().find(|(_, line)| line.contains("handing over at")).map(|(at, _)| *at)
            } else {
                kernel
            };
            if let Some(kernel) = kernel {
                let _ = writeln!(text, "- The kernel started at about {:.0} ms", ms(kernel));
            }
            match (handed, fact_time("fact user space")) {
                (Some(handed), Some(user)) => {
                    // The camera looks every 20 ms: what came before may still be on its way.
                    let frames = film.between(handed + Duration::from_millis(60), user);
                    let _ = writeln!(text, "- Pictures from {:.0} ms to user space ({:.0} ms):", ms(handed), ms(user));
                    text.push_str(&describe(film, frames));
                    let kept = frames.len() == 1;
                    let _ = writeln!(text, "- **The picture lasted until user space: {}**", yes(kept));
                    if let Some(last) = frames.last() {
                        let after = film.frames().iter().find(|frame| frame.at > user && frame.picture != last.picture);
                        if let Some(frame) = after {
                            let _ = writeln!(text, "- It changed next at {:.0} ms:", ms(frame.at));
                            text.push_str(&describe(film, std::slice::from_ref(frame)));
                        }
                    }
                }
                _ => text.push_str("- The hand-over or the start of user space is missing from the logs.\n"),
            }
            if let (Some((_, _, Some(untouched))), Some((_, _, Some(closed)))) =
                (step("untouched"), step("cards-closed"))
            {
                let _ = writeln!(text, "- At the probe's first step: {}", untouched.describe());
                let _ = writeln!(text, "- After it opened and closed the cards: {}", closed.describe());
                let _ = writeln!(
                    text,
                    "- **Opening and closing the cards kept the picture: {}**",
                    yes(untouched == closed)
                );
            }
        }
        Question::Takeover => {
            if let (Some((_, before, _)), Some((_, left, _))) = (step("before"), step("simpledrm-left")) {
                let frames = film.between(*before, *left);
                text.push_str("- Pictures while the probe drew on simpledrm:\n");
                text.push_str(&describe(film, frames));
                // The first frame is what was there before the probe drew.
                let dark = frames.iter().skip(1).any(|frame| film.picture(frame).is_solid([0; 3]));
                let _ = writeln!(text, "- **A black frame when the probe drew on simpledrm: {}**", yes(dark));
            }
            let _ = writeln!(
                text,
                "- **simpledrm's picture stayed after its process left: {}**",
                yes(is("simpledrm-left", MAGENTA))
            );
            if let (Some(loading), Some((_, loaded, _))) = (fact_time("fact loading"), step("driver-loaded")) {
                let frames = film.between(loading, *loaded);
                let _ = writeln!(text, "- Pictures while {} took over:", boot.gpu.driver());
                text.push_str(&describe(film, frames));
                let kept = frames.iter().all(|frame| film.picture(frame).is_solid(MAGENTA));
                let _ = writeln!(text, "- **{} kept the picture: {}**", boot.gpu.driver(), yes(kept));
            }
            if let (Some((_, loaded, _)), Some((_, left, _))) = (step("driver-loaded"), step("real-left")) {
                let frames = film.between(*loaded, *left);
                let _ = writeln!(text, "- Pictures while the probe drew on {}:", boot.gpu.driver());
                text.push_str(&describe(film, frames));
            }
            let _ = writeln!(
                text,
                "- **{}'s picture stayed after its process left: {}**",
                boot.gpu.driver(),
                yes(is("real-left", CYAN))
            );
        }
        Question::Renderer => {
            if let Some((_, _, Some(picture))) = step("shown") {
                let _ = writeln!(
                    text,
                    "- On screen once shown: {}x{}, {}",
                    picture.width,
                    picture.height,
                    picture.describe()
                );
            }
        }
        _ => {}
    }
    text
}

/// The second half of question 8, on this computer: its own initramfs
/// configuration as it is, without Plymouth's hook, and without it but with
/// the prototype renderer, which has its font inside. Compressed as
/// mkinitcpio does by default.
fn sizes(dir: &Path) -> Result<String> {
    fs::create_dir_all(dir)?;
    let config = fs::read_to_string("/etc/mkinitcpio.conf").context("reading /etc/mkinitcpio.conf")?;
    let hooks = config
        .lines()
        .find_map(|line| line.trim().strip_prefix("HOOKS=("))
        .and_then(|rest| rest.strip_suffix(')'))
        .context("no HOOKS=(…) in /etc/mkinitcpio.conf")?;
    let without: Vec<&str> = hooks.split_whitespace().filter(|hook| *hook != "plymouth").collect();
    // Where this computer has it: after systemd, before what loads the drivers.
    let mut with = without.clone();
    let at = with.iter().position(|hook| *hook == "systemd" || *hook == "udev").map_or(1, |at| at + 1);
    with.insert(at, "plymouth");
    let renderer = vm::static_programs()?.join("mlem-vm-first-frame");
    let kernel = Kernel::find()?;
    let mut text = String::new();
    let mut sizes = Vec::new();
    let builds = [
        ("without Plymouth", without.join(" "), String::new()),
        ("with Plymouth's hook", with.join(" "), String::new()),
        ("without Plymouth, with the prototype renderer", without.join(" "), renderer.display().to_string()),
    ];
    for (name, hooks, files) in builds {
        let image = dir.join(format!("{}.img", name.replace([' ', ','], "-")));
        let config_path = dir.join("mkinitcpio.conf");
        fs::write(&config_path, format!("MODULES=()\nBINARIES=()\nFILES=({files})\nHOOKS=({hooks})\n"))?;
        eprintln!("xtask: mkinitcpio, {name}");
        let out = Command::new("mkinitcpio")
            .arg("--config")
            .arg(&config_path)
            .args(["--kernel", kernel.version(), "--nopost", "--nocolor", "--generate"])
            .arg(&image)
            .output()
            .context("starting mkinitcpio")?;
        if !out.status.success() || !image.is_file() {
            bail!("mkinitcpio failed ({}): {}", out.status, String::from_utf8_lossy(&out.stderr).trim());
        }
        let size = fs::metadata(&image)?.len();
        let _ = writeln!(text, "- {name} ({hooks}): {} kB", size / 1024);
        sizes.push(size);
    }
    let kb = |a: u64, b: u64| (i128::from(a) - i128::from(b)) / 1024;
    let _ = writeln!(
        text,
        "- **Plymouth's hook adds {} kB; the prototype renderer adds {} kB**",
        kb(sizes[1], sizes[0]),
        kb(sizes[2], sizes[0])
    );
    let _ = writeln!(text, "- The prototype itself is {} kB, uncompressed", fs::metadata(&renderer)?.len() / 1024);
    Ok(text)
}

fn describe(film: &Film, frames: &[mlem_vm_camera::Frame]) -> String {
    frames
        .iter()
        .map(|frame| {
            let picture = film.picture(frame);
            format!(
                "  - {:>7.0} ms: picture {} ({}x{}, {})\n",
                ms(frame.at),
                frame.picture,
                picture.width,
                picture.height,
                picture.describe()
            )
        })
        .collect()
}

fn ms(at: Duration) -> f64 {
    at.as_secs_f64() * 1000.0
}

fn yes(answer: bool) -> &'static str {
    if answer { "yes" } else { "no" }
}
