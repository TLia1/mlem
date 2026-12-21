//! `cargo xtask test`: the scenarios of docs/development/testing.md that M1
//! to M5 can pass, each a boot of the test VM, or several for `stall` and
//! `hundred-boots`. M3's look at the handoff chain too (`chain.rs`). From
//! M4 on, each can run with each theme (`--theme`). M5's go on until QEMU
//! stops: `update`, `reboot` and `poweroff` watch the screen to the end.
//!
//! Each boot has the camera on the screen, the agent of
//! `tests/vm/scenarios` in the VM, and QMP's keyboard. The screen is read
//! by colour: the plain look uses none of the console's palette, so a
//! pixel of that palette that was not in Catnip's frame is console text
//! (mlem-core's `plain`). What each
//! boot found is printed and kept in `target/vm/test/NAME`, with the film
//! when it failed; `report.txt` there has all of it.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use mlem_core::plain::{CONSOLE, DIM, ERROR, Rgb, TEXT, WARNING};
use mlem_vm_camera::{Camera, Film, Picture};

use crate::chain;
use crate::lines::Lines;
use crate::vm::{Running, Screen, Splash, Vm};
use crate::{Gpu, TestArgs, root, setup, target_dir};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Scenario {
    /// The passphrase typed in Mlem's prompt unlocks the root, and the
    /// screen shows no console text from Catnip's hand-over on.
    Unlock,
    /// Mlem says that a passphrase was wrong, and the right one works.
    WrongPassphrase,
    /// fr(latin9) and us, and a passphrase with a dead key: `pêche`.
    Layout,
    /// The prompt says so, and the keyboard's light follows.
    CapsLock,
    /// The passphrase typed on the serial console instead; Mlem's prompt goes.
    Serial,
    /// A request that expires leaves the screen, and Mlem leaves for the
    /// emergency shell that follows.
    Timeout,
    /// `kill -9` on mlemd during a prompt: the console prompt can be read
    /// within 1 s, and typed into.
    KillCore,
    /// mlemd stopped during a prompt: the watchdog ends it, and the console
    /// prompt follows.
    HangCore,
    /// mlemd crosses to the real root: its unit is active there, and it
    /// answers a request made there.
    SwitchRoot,
    /// `kill -9` on the renderer with half the passphrase typed: the plain
    /// look takes over within 300 ms, then a new renderer, and the rest of
    /// the passphrase unlocks.
    KillRenderer,
    /// The renderer stopped with half the passphrase typed: mlemd kills it
    /// when it no longer answers, and the rest is as with kill-renderer.
    HangRenderer,
    /// A theme that does not compile: `mlem bundle` says why and leaves it
    /// out, the default theme is shown, and the boot is otherwise the same.
    BrokenTheme,
    /// No graphics card: no splash, and the console's prompt works.
    NoGpu,
    /// Every option of the `plymouth` command does what
    /// docs/design/compatibility.md says, in the real root.
    PlymouthCommand,
    /// A root that cannot be mounted: the emergency shell can be read, and
    /// takes keys.
    Emergency,
    /// Nobody says `quit`: Mlem leaves by itself, and a getty can be seen.
    NoQuit,
    /// Without a display manager, plymouth-quit.service ends Mlem, and the
    /// console shows a login prompt.
    ToGetty,
    /// This computer's Mrrp follows Mlem: `deactivate` is answered within
    /// 20 ms, Mlem's last frame stays until the greeter's first, the handoff
    /// record is there and then gone, and Mlem leaves when Mrrp says `quit`.
    ToMrrp,
    /// Catnip's `display.handoff = "firmware"`: its frame and Mlem's bridge
    /// frame are the same, pixel for pixel, until the prompt.
    CatnipFirmware,
    /// The same with `display.handoff = "color"` and the test theme.
    CatnipColor,
    /// The same with `display.handoff = "image"` and the test theme's picture.
    CatnipImage,
    /// Catnip's picture is not in the bundle: the bridge frame is Catnip's
    /// colour, and the prompt comes over it.
    CatnipMismatch,
    /// OVMF starts the kernel itself: the firmware's logo is the bridge frame.
    NoCatnip,
    /// Catnip sets 1024x768, not the firmware's mode: Mlem keeps it, and
    /// gives no lit output a mode-set.
    ModeChange,
    /// The real driver is loaded with half the passphrase typed: the picture
    /// is the same before and after, and the rest of the passphrase unlocks.
    LateGpu,
    /// mlemd, mrrpd and Mrrp's greeter, each stopped for 2 s at a step of the
    /// two handoffs, one boot for each: every boot ends on Mrrp's login
    /// screen with the disk unlocked.
    Stall,
    /// 100 boots to Mrrp's login screen with a passphrase (MLEM_BOOTS=N for
    /// another number), and never a gap. Not in the default list: it takes
    /// most of an hour.
    HundredBoots,
    /// Three more disks in the real root's crypttab: the one with the root's
    /// passphrase asks nothing, and the two others ask at once after the
    /// switch, and are answered.
    TwoDisks,
    /// Two disks in the real root's crypttab that only the TPM opens, with
    /// swtpm: `tpm` opens without a request, and `moved`, sealed to a PCR
    /// value that is not there, asks for its recovery key, which opens it.
    Token,
    /// systemd-cryptsetup's "confirm presence on security token" message,
    /// its bytes on Plymouth's socket: a prompt without a field, gone when
    /// the empty message hides it.
    Fido2Message,
    /// An offline update: its mode, its progress and a message, then a
    /// reboot; the update stays on screen until QEMU stops.
    Update,
    /// A reboot once the boot is over: the theme's "Restarting" until QEMU
    /// stops, from a mlemd that mlem-shutdown@reboot.service starts.
    Reboot,
    /// The same with a power-off, and "Powering off".
    Poweroff,
    /// `mlem try rise` once the boot is over, as root in the real root: its
    /// prompt on a VT of its own, "wrong" refused, any other passphrase
    /// taken, and tty1 in front again in text mode at its end; then once
    /// more, ended by Ctrl+Alt+Backspace.
    Try,
}

impl Scenario {
    fn name(self) -> String {
        self.to_possible_value().map(|value| value.get_name().to_owned()).unwrap_or_default()
    }

    /// M3's: the handoff chain, with the monitor and the bridge frame's checks.
    /// The theme a run has unless `--theme` says otherwise. Those about the
    /// bridge frame compare it with Catnip's, pixel for pixel, until the
    /// prompt and after it: the plain look leaves it alone, and a theme
    /// comes in over it as soon as there is a prompt.
    fn default_theme(self) -> &'static str {
        match self {
            Self::CatnipFirmware
            | Self::CatnipColor
            | Self::CatnipImage
            | Self::CatnipMismatch
            | Self::NoCatnip
            | Self::ModeChange => "plain",
            // A theme by its folder, as one being made is tried.
            Self::Try => "rise",
            _ => DEFAULT_THEME,
        }
    }

    fn chain(self) -> bool {
        matches!(
            self,
            Self::ToMrrp
                | Self::CatnipFirmware
                | Self::CatnipColor
                | Self::CatnipImage
                | Self::CatnipMismatch
                | Self::NoCatnip
                | Self::ModeChange
                | Self::LateGpu
                | Self::Stall
                | Self::HundredBoots
        )
    }

    /// Catnip's settings for the scenario, after the VM's own.
    fn catnip_settings(self) -> String {
        const THEME: &str = "[display]\ntheme = \"mlem-vm\"\n";
        match self {
            Self::CatnipFirmware => "[display]\nhandoff = \"firmware\"\n".to_owned(),
            Self::CatnipColor => format!("{THEME}handoff = \"color\"\n"),
            Self::CatnipImage | Self::CatnipMismatch | Self::LateGpu | Self::Stall | Self::HundredBoots => {
                format!("{THEME}handoff = \"image\"\n")
            }
            Self::ModeChange => format!("{THEME}handoff = \"image\"\nresolution = \"1024x768\"\n"),
            _ => String::new(),
        }
    }
}

/// One boot of a scenario: most have one, `stall` and `hundred-boots` many.
#[derive(Debug, Clone, Copy)]
enum Round {
    One,
    /// The agent's command that stalls a process.
    Stall(&'static str),
    Boot,
}

/// `stall`'s boots (docs/development/testing.md): each process of the two
/// handoffs, stopped for 2 s at one of its steps. `at-the-prompt` is sent
/// when the request comes.
const STALLS: [(&str, &str); 6] = [
    ("mlemd-at-start", "stall mlemd mlemd 2000"),
    ("mlemd-at-the-prompt", "stall now mlemd 2000"),
    ("mlemd-at-deactivate", "stall mrrpd mlemd 2000"),
    ("mrrpd-at-start", "stall mrrpd mrrpd 2000"),
    ("greeter-at-start", "stall mrrp-greeter mrrp-greeter 2000"),
    ("mlemd-at-quit", "stall mrrp-greeter mlemd 2000"),
];

/// How long before saying "reboot: Restarting system" the kernel may
/// switch the outputs off: it measured 170 ms *(VM)*.
const OUTPUTS_OFF: Duration = Duration::from_millis(500);

/// The plain look draws its text with at least this many pixels, and so
/// do the themes of `themes`, which use its colours.
const SOME: usize = 40;

/// The theme a run has unless `--theme` says otherwise.
const DEFAULT_THEME: &str = "default";

pub fn run(args: &TestArgs) -> Result<()> {
    let scenarios = if args.scenarios.is_empty() {
        Scenario::value_variants().iter().copied().filter(|scenario| *scenario != Scenario::HundredBoots).collect()
    } else {
        args.scenarios.clone()
    };
    let dir = target_dir().join("vm/test");
    fs::create_dir_all(&dir)?;
    let mut report = String::new();
    let mut failed = Vec::new();
    let runs: Vec<(&str, Scenario)> = if args.theme.is_empty() {
        scenarios.iter().map(|&scenario| (scenario.default_theme(), scenario)).collect()
    } else {
        args.theme.iter().flat_map(|theme| scenarios.iter().map(move |&scenario| (theme.as_str(), scenario))).collect()
    };
    for &(theme, scenario) in &runs {
        // With one theme, as before M4; with several, each in its own folder.
        let (name, folder) = if args.theme.len() <= 1 {
            (scenario.name(), dir.join(scenario.name()))
        } else {
            (format!("{theme}/{}", scenario.name()), dir.join(theme).join(scenario.name()))
        };
        eprintln!("xtask: test {name}");
        let started = Instant::now();
        let (passed, notes) = match try_scenario(scenario, args.gpu, theme, &folder) {
            Ok(notes) => (true, notes),
            Err(e) => (false, format!("- **{e:#}**\n")),
        };
        if !passed {
            failed.push(name.clone());
        }
        let verdict = if passed { "passed" } else { "FAILED" };
        let text = format!("## {name}: {verdict} ({:.0} s)\n\n{notes}\n", started.elapsed().as_secs_f64());
        eprint!("{text}");
        report.push_str(&text);
        fs::write(dir.join("report.txt"), &report)?;
    }
    eprintln!("xtask: all of it is in {}", dir.join("report.txt").display());
    if !failed.is_empty() {
        bail!("{} of {} scenarios failed: {}", failed.len(), runs.len(), failed.join(", "));
    }
    Ok(())
}

/// A boot of the VM for a scenario.
struct Boot {
    running: Running,
    camera: Option<Camera>,
    agent: Lines,
    serial: Lines,
    /// The agent's lines read so far.
    read: usize,
    notes: String,
    /// Runs of `plymouth` so far.
    runs: u32,
    /// `splash.theme` of the run.
    theme: String,
    /// What the camera saw at Catnip's handoff: its pixels are not console
    /// text, whatever their colours.
    handoff_frame: Option<Arc<Picture>>,
    /// QEMU has stopped by itself: the agent is gone.
    stopped: bool,
    /// mlemd's journal, read before the VM stopped.
    kept_log: Option<String>,
}

fn try_scenario(scenario: Scenario, gpu: Gpu, theme: &str, dir: &Path) -> Result<String> {
    let rounds: Vec<(String, Round)> = match scenario {
        Scenario::Stall => STALLS.iter().map(|&(name, command)| (name.to_owned(), Round::Stall(command))).collect(),
        Scenario::HundredBoots => {
            let boots = std::env::var("MLEM_BOOTS").ok().and_then(|n| n.parse().ok()).unwrap_or(100);
            (1..=boots).map(|n| (format!("boot-{n:03}"), Round::Boot)).collect()
        }
        _ => return boot_once(scenario, gpu, theme, dir, Round::One),
    };
    let mut notes = String::new();
    let mut failed = Vec::new();
    let started = Instant::now();
    for (name, round) in rounds {
        eprintln!("xtask: test {} {name}", scenario.name());
        match boot_once(scenario, gpu, theme, &dir.join(&name), round) {
            Ok(said) if matches!(round, Round::Boot) => {
                // A line for each boot: when the firmware's logo came, and
                // Mrrp's login screen.
                let note = |what: &str| {
                    said.lines().find(|line| line.contains(what)).map(|line| line.trim_start_matches("- "))
                };
                let logo = note("From the firmware's logo").unwrap_or("");
                let mrrp = note("Mrrp's login screen").unwrap_or("passed");
                let _ = writeln!(notes, "- {name}: {logo} {mrrp}");
            }
            Ok(said) => {
                let _ = writeln!(notes, "- **{name}**:");
                for line in said.lines() {
                    let _ = writeln!(notes, "  {line}");
                }
            }
            Err(e) => {
                let _ = writeln!(notes, "- **{name}: {e:#}**");
                failed.push(name);
            }
        }
        if scenario == Scenario::HundredBoots {
            eprintln!("xtask: {:.0} min so far, {} failed", started.elapsed().as_secs_f64() / 60.0, failed.len());
        }
    }
    if !failed.is_empty() {
        bail!("{notes}{} boots failed: {}", failed.len(), failed.join(", "));
    }
    Ok(notes)
}

fn boot_once(scenario: Scenario, gpu: Gpu, theme: &str, dir: &Path, round: Round) -> Result<String> {
    let name = scenario.name();
    let gpu = if scenario == Scenario::NoGpu { Gpu::None } else { gpu };
    // tests/vm/themes/broken, whatever --theme says.
    let theme = if scenario == Scenario::BrokenTheme { "broken" } else { theme };
    let mut arguments = vec![format!("mlem.vm.scenario={name}"), "mlem.debug=1".to_owned()];
    let mut vconsole = None;
    let more_disks: &'static [&'static str] = match scenario {
        Scenario::TwoDisks => &setup::TWO_DISKS,
        Scenario::Token => &setup::TOKEN_DISKS,
        _ => &[],
    };
    match scenario {
        // The last console= is /dev/console, where systemd's console agent asks.
        Scenario::Serial => arguments.push("console=ttyS0".to_owned()),
        Scenario::Timeout => arguments.push("rd.luks.options=timeout=8s".to_owned()),
        // The mount fails with EINVAL, and the initramfs goes to emergency.target.
        // Its root account is locked: sulogin lets root in anyway.
        Scenario::Emergency => arguments
            .extend(["rootflags=mlem-vm-no-such-option", "systemd.setenv=SYSTEMD_SULOGIN_FORCE=1"].map(str::to_owned)),
        // As with a display manager that conflicts with it and never says `quit`.
        Scenario::NoQuit => arguments.push("systemd.mask=plymouth-quit.service".to_owned()),
        Scenario::Layout => {
            vconsole = Some("XKBLAYOUT=fr,us\nXKBVARIANT=latin9,\nXKBOPTIONS=grp:alt_shift_toggle\n".to_owned());
        }
        // The real driver waits for the scenario to load it.
        Scenario::LateGpu => arguments.push(format!("modprobe.blacklist={}", gpu.driver())),
        // As the system-update generator would have it, with /system-update.
        Scenario::Update => arguments.push("systemd.unit=system-update.target".to_owned()),
        _ => {}
    }
    if scenario.chain() {
        arguments.push("mlem.vm.monitor".to_owned());
    }
    // More for the kernel's command line, to look into a failure: such as
    // `loglevel=6 systemd.journald.forward_to_kmsg=1`, which puts the
    // journal on the serial port, up to the end of a shutdown.
    if let Ok(more) = std::env::var("MLEM_VM_APPEND") {
        arguments.extend(more.split_whitespace().map(str::to_owned));
    }
    let filmed = gpu != Gpu::None && gpu != Gpu::VirtioVgaGl;
    let vm = Vm {
        splash: Splash::Mlem,
        screen: Screen::Hidden,
        terminal: false,
        catnip: scenario != Scenario::NoCatnip,
        gpu,
        arguments,
        probe: true,
        snapshot: true,
        paused: filmed,
        vconsole,
        catnip_settings: scenario.catnip_settings(),
        catnip_pictures: scenario != Scenario::CatnipMismatch,
        theme: theme.to_owned(),
        more_disks,
        tpm: scenario == Scenario::Token,
    };
    let mut running = vm.prepare(dir, false)?.start()?;
    let camera = if filmed { Some(Camera::start(running.qmp.clone(), running.started, dir)?) } else { None };
    if filmed {
        running.go()?;
    }
    let agent = running.probe.clone().context("the VM has no port for the agent")?;
    let serial = running.serial.clone().context("the VM's serial port is not on a socket")?;
    let mut boot = Boot {
        running,
        camera,
        agent,
        serial,
        read: 0,
        notes: String::new(),
        runs: 0,
        theme: theme.to_owned(),
        handoff_frame: None,
        stopped: false,
        kept_log: None,
    };
    let result = script(scenario, &mut boot, round);
    // The requests' files as systemd wrote them, for tests/recordings.
    for (_, line) in boot.agent.all() {
        if let Some((name, hex)) = line.strip_prefix("file ").and_then(|rest| rest.split_once(' ')) {
            let bytes: Option<Vec<u8>> = (0..hex.len())
                .step_by(2)
                .map(|i| hex.get(i..i + 2).and_then(|pair| u8::from_str_radix(pair, 16).ok()))
                .collect();
            if let Some(bytes) = bytes {
                fs::write(dir.join(name), bytes)?;
            }
        }
    }
    // mlemd's journal, kept on every run: after a reboot, as it was before.
    let log = boot.kept_log.take().unwrap_or_else(|| boot.journal("mlem-log"));
    fs::write(dir.join("mlem.log"), &log)?;
    if result.is_err() {
        // The whole journal is in the real root: get there through the
        // serial console, where systemd's console agent asks too. Its
        // prompt ends with no newline, so it cannot be waited for.
        if !boot.in_real_root() && !boot.stopped {
            let _ = boot.serial.send(setup::PASSPHRASE);
            let _ = boot.agent.wait_for(0, Duration::from_secs(30), |line| (line == "real-root").then_some(()));
        }
        fs::write(dir.join("journal.log"), boot.journal("journal"))?;
        let tail: Vec<&str> = log.lines().rev().take(12).collect();
        let _ = writeln!(
            boot.notes,
            "- The end of mlemd's journal:\n\n```\n{}\n```",
            tail.into_iter().rev().collect::<Vec<_>>().join("\n")
        );
    }
    boot.running.stop()?;
    let film = boot.camera.take().map(Camera::stop);
    let notes = std::mem::take(&mut boot.notes);
    match (result, film) {
        (Ok(()), _) => Ok(notes),
        (Err(e), film) => {
            if let Some(film) = film {
                film.save(&dir.join("film"))?;
            }
            Err(e.context(format!("{notes}the film is in {}", dir.join("film").display())))
        }
    }
}

fn script(scenario: Scenario, boot: &mut Boot, round: Round) -> Result<()> {
    if let Round::Stall(command) = round
        && !command.starts_with("stall now ")
    {
        // As soon as the agent is there: mlemd may start right after.
        boot.agent_line(Duration::from_secs(60), |line| line.starts_with("clock ").then_some(()))?;
        boot.agent.send(command)?;
    }
    // Catnip hands over in a few seconds, and the request comes a few after.
    let (_, asked_at) = boot.agent_line(Duration::from_secs(60), |line| line.starts_with("asked ").then_some(()))?;
    if let Round::Stall(command) = round
        && command.starts_with("stall now ")
    {
        boot.agent.send(command)?;
    }
    let handed = boot.handed_over();
    boot.handoff_frame = handed.and_then(|at| {
        let film = boot.camera.as_ref()?.film();
        film.at(at).map(|frame| film.picture(frame).clone())
    });
    if scenario == Scenario::NoGpu {
        // The console agent's prompt, on the screenless VT: the keys go there.
        thread::sleep(Duration::from_secs(2));
        boot.type_text(&format!("{}\n", setup::PASSPHRASE))?;
        boot.agent_line(Duration::from_secs(60), |line| (line == "real-root").then_some(()))?;
        let journal = boot.journal("journal");
        let held = journal.lines().any(|line| line.contains("mlemd") && line.contains("graphics mode"));
        if held {
            bail!("mlemd took the VT, with no screen to draw on");
        }
        boot.note("The console's prompt took the passphrase; mlemd never took the VT.");
        return Ok(());
    }
    let prompt = boot.screen(
        Duration::from_secs(if matches!(round, Round::Stall(_)) { 20 } else { 10 }),
        "Mlem's prompt",
        |picture| count(picture, TEXT) > SOME,
    )?;
    boot.snap("prompt")?;
    if prompt > asked_at {
        boot.note(&format!(
            "The prompt was on screen {:.0} ms after the agent saw the request.",
            ms(prompt - asked_at)
        ));
    } else {
        boot.note("The prompt was on screen before the agent, which looks every 20 ms, saw the request.");
    }
    let mut text_from = None;
    // Mlem's bridge frame, as the camera saw it before the prompt.
    let bridge = if scenario.chain() && scenario != Scenario::LateGpu && !matches!(round, Round::Stall(_)) {
        Some(boot.check_bridge(scenario, prompt)?)
    } else {
        None
    };
    // Where the monitor stops being looked at, on the camera's clock.
    let mut monitor_until = None;

    match scenario {
        Scenario::CatnipFirmware
        | Scenario::CatnipColor
        | Scenario::CatnipImage
        | Scenario::CatnipMismatch
        | Scenario::NoCatnip
        | Scenario::ModeChange => {
            boot.unlock(setup::PASSPHRASE)?;
            let mlem = bridge.as_ref().context("no bridge frame")?;
            boot.check_bridge_after(scenario, mlem)?;
        }
        Scenario::LateGpu => boot.late_gpu()?,
        Scenario::Stall => {
            let greeter = boot.until_greeter(None, prompt)?;
            text_from = Some(greeter);
            monitor_until = Some(greeter);
            // A stall at quit ends after the login screen has come.
            let stalled = boot
                .agent
                .wait_for(0, Duration::from_secs(10), |line| line.strip_prefix("stalled ").map(str::to_owned));
            match stalled {
                Some((_, _, stalled)) => boot.note(&format!("Stalled: {stalled} (name, PID, ms).")),
                None => bail!("the agent stalled nothing: the process never came"),
            }
            // Mlem has gone at Mrrp's quit; or, if Mrrp stopped waiting for
            // `deactivate` (2 s) and says no quit, it stays deactivated, for
            // mlem-quit-late.service, which the scenarios leave out.
            let deadline = Instant::now() + Duration::from_secs(10);
            while boot.mlem_state()?.0 == "active" {
                if Instant::now() > deadline {
                    let log = boot.journal("journal");
                    let gave_up = log.lines().any(|line| line.contains("mlemd") && line.contains("gave up master"));
                    let mrrp_gave_up = log.lines().any(|line| line.contains("the boot splash does not answer"));
                    if !(gave_up && mrrp_gave_up) {
                        bail!("Mlem was still there 10 s after Mrrp's login screen");
                    }
                    boot.note(
                        "Mrrp stopped waiting for deactivate's answer and said no quit: Mlem stayed, deactivated, \
                         for mlem-quit-late.service.",
                    );
                    break;
                }
                thread::sleep(Duration::from_millis(500));
            }
        }
        Scenario::HundredBoots => {
            let greeter = boot.until_greeter(bridge.as_ref(), prompt)?;
            text_from = Some(greeter);
            monitor_until = Some(greeter);
        }
        Scenario::Unlock => {
            boot.agent.send("mlemd-memory")?;
            let (memory, _) =
                boot.agent_line(Duration::from_secs(5), |line| line.strip_prefix("memory ").map(str::to_owned))?;
            let (private, rss) = memory.split_once(' ').unwrap_or((&memory, "?"));
            boot.note(&format!("mlemd, with the prompt on screen: {private} kB of private memory, {rss} kB resident."));
            boot.unlock(setup::PASSPHRASE)?;
        }
        Scenario::WrongPassphrase => {
            let from = boot.read;
            boot.type_text("nope\n")?;
            // systemd-cryptsetup asks again, after cryptsetup has said no.
            boot.agent
                .wait_for(from, Duration::from_secs(30), |line| line.starts_with("asked ").then_some(()))
                .context("no second request after a wrong passphrase")?;
            boot.screen(Duration::from_secs(10), "\"Wrong passphrase\"", |picture| count(picture, ERROR) > SOME)?;
            boot.snap("wrong")?;
            boot.note("The second prompt said that the passphrase was wrong.");
            boot.unlock(setup::PASSPHRASE)?;
        }
        Scenario::Layout => {
            // pêche on a French keyboard: ^ is a dead key where a US keyboard has [.
            for key in ["p", "bracket_left", "e", "c", "h", "e"] {
                boot.keys(&[key])?;
            }
            thread::sleep(Duration::from_millis(300));
            boot.snap("typed")?;
            boot.keys(&["ret"])?;
            boot.agent_line(Duration::from_secs(60), |line| (line == "real-root").then_some(()))?;
            boot.note(&format!("`{}` typed on fr(latin9) unlocked the disk.", setup::SECOND_PASSPHRASE));
        }
        Scenario::CapsLock if crate::vm::is_converted(&boot.theme) => {
            // Plymouth's themes say it with a picture of their own, in their
            // own colours: only the lights can be checked.
            boot.keys(&["caps_lock"])?;
            thread::sleep(Duration::from_millis(500));
            boot.snap("caps-lock")?;
            if !boot.caps_lock_lit()? {
                bail!("Caps Lock is on, and no keyboard's light says so");
            }
            boot.keys(&["caps_lock"])?;
            thread::sleep(Duration::from_millis(500));
            if boot.caps_lock_lit()? {
                bail!("Caps Lock is off, and a keyboard's light is still on");
            }
            boot.note("The lights followed Caps Lock, on and off; a converted theme's picture for it was not looked for (caps-lock.png).");
            boot.unlock(setup::PASSPHRASE)?;
        }
        Scenario::CapsLock => {
            boot.keys(&["caps_lock"])?;
            boot.screen(Duration::from_secs(5), "\"Caps Lock is on\"", |picture| count(picture, WARNING) > SOME)?;
            boot.snap("caps-lock")?;
            if !boot.caps_lock_lit()? {
                bail!("Caps Lock is on, and no keyboard's light says so");
            }
            boot.keys(&["caps_lock"])?;
            boot.screen(Duration::from_secs(5), "no \"Caps Lock is on\"", |picture| count(picture, WARNING) == 0)?;
            if boot.caps_lock_lit()? {
                bail!("Caps Lock is off, and a keyboard's light is still on");
            }
            boot.note("The prompt and the lights followed Caps Lock, on and off.");
            boot.unlock(setup::PASSPHRASE)?;
        }
        Scenario::Serial => {
            let from = boot.read;
            thread::sleep(Duration::from_secs(1));
            boot.serial.send(setup::PASSPHRASE)?;
            boot.agent
                .wait_for(from, Duration::from_secs(30), |line| line.starts_with("gone ").then_some(()))
                .context("the request stayed after the passphrase was typed on the serial console")?;
            boot.screen(Duration::from_secs(5), "the prompt gone", |picture| count(picture, TEXT) == 0)?;
            boot.agent_line(Duration::from_secs(60), |line| (line == "real-root").then_some(()))?;
            boot.note("The serial console's prompt took the passphrase, and Mlem's left the screen.");
        }
        Scenario::Timeout => {
            let gone = boot.screen(Duration::from_secs(30), "the prompt gone", |picture| count(picture, TEXT) == 0)?;
            let after = gone.saturating_sub(asked_at);
            boot.note(&format!(
                "The prompt left the screen {:.1} s after the request came, with timeout=8s.",
                after.as_secs_f64()
            ));
            if after < Duration::from_secs(7) {
                bail!("the prompt left before the request expired");
            }
            // The disk stays locked: emergency.service says `plymouth quit`,
            // and its shell may be seen from now on.
            text_from = Some(gone);
        }
        Scenario::KillCore | Scenario::HangCore => {
            let (command, limit) = if scenario == Scenario::KillCore {
                ("kill-mlemd", Duration::from_secs(1))
            } else {
                // WatchdogSec=10s, and the watchdog's own lateness.
                ("stop-mlemd", Duration::from_secs(13))
            };
            boot.agent.send(command)?;
            let (_, signalled) =
                boot.agent_line(Duration::from_secs(5), |line| line.starts_with("mlemd ").then_some(()))?;
            text_from = Some(signalled);
            let readable =
                boot.screen(limit + Duration::from_secs(10), "console text", |picture| boot.console(picture) > SOME)?;
            let after = readable.saturating_sub(signalled);
            boot.snap("console")?;
            boot.note(&format!(
                "The console's prompt could be read {:.0} ms after mlemd was {}.",
                ms(after),
                if scenario == Scenario::KillCore { "killed" } else { "stopped" }
            ));
            if after > limit {
                bail!("the console came back {:.0} ms after, more than {:.0} ms", ms(after), ms(limit));
            }
            boot.unlock(setup::PASSPHRASE)?;
            boot.note("The console's prompt took the passphrase.");
        }
        Scenario::KillRenderer | Scenario::HangRenderer => boot.renderer_fails(scenario)?,
        Scenario::BrokenTheme => {
            let said = fs::read_to_string(boot.running.dir.join("bundle.log"))?;
            let why =
                said.lines().find(|line| line.contains(".slint:")).context("mlem bundle said nothing of the theme")?;
            boot.note(&format!("mlem bundle said: `{}`", why.trim()));
            if !said.contains("theme broken does not compile") {
                bail!("mlem bundle did not say that it left the theme out");
            }
            let log = boot.journal("mlem-log");
            if !log.contains("there is no theme broken in the bundle") || !log.contains("default loaded") {
                bail!("the renderer did not say that the default theme takes the broken one's place");
            }
            if journal_at(&log, ": the theme", 0.0).is_none() {
                bail!("the default theme was never on screen");
            }
            boot.note("The renderer said that the default theme took the broken one's place, and showed it.");
            boot.unlock(setup::PASSPHRASE)?;
        }
        Scenario::SwitchRoot => {
            boot.unlock(setup::PASSPHRASE)?;
            thread::sleep(Duration::from_secs(1));
            boot.agent.send("find-mlemd")?;
            let (pid, _) =
                boot.agent_line(Duration::from_secs(5), |line| line.strip_prefix("mlemd ").map(str::to_owned))?;
            // PID 1 may still be starting again in the real root, and then
            // `systemctl` gets no answer: it is asked again.
            let mut tries = 0;
            let (state, main_pid) = loop {
                let from = boot.read;
                boot.agent.send("show-mlem")?;
                boot.agent_line(Duration::from_secs(10), |line| (line == "shown").then_some(()))?;
                let all = boot.agent.all();
                let shown = |key: &str| {
                    all[from..]
                        .iter()
                        .find_map(|(_, line)| line.strip_prefix("show ")?.strip_prefix(key)?.strip_prefix('='))
                        .unwrap_or("?")
                        .to_owned()
                };
                tries += 1;
                if shown("ActiveState") != "?" || tries == 10 {
                    break (shown("ActiveState"), shown("MainPID"));
                }
                thread::sleep(Duration::from_millis(500));
            };
            boot.note(&format!(
                "In the real root, mlem.service is {state}, its main process {main_pid}, and @mlemd is {pid}."
            ));
            if state != "active" || main_pid != pid {
                bail!("mlem.service is not the running mlemd in the real root");
            }
            let from = boot.read;
            boot.agent.send("ask mlem-vm:switch-root")?;
            boot.agent
                .wait_for(from, Duration::from_secs(10), |line| line.starts_with("asked ").then_some(()))
                .context("no request from the real root")?;
            boot.screen(Duration::from_secs(5), "Mlem's prompt in the real root", |picture| {
                count(picture, TEXT) > SOME
            })?;
            boot.type_text("mlem\n")?;
            let (answer, _) =
                boot.agent_line(Duration::from_secs(10), |line| line.strip_prefix("answer ").map(str::to_owned))?;
            if answer != "mlem" {
                bail!("the answer from the real root was {answer:?}");
            }
            boot.note("mlemd answered a request made in the real root.");
            if boot.theme != "plain" {
                boot.renderer_crosses()?;
            }
        }
        Scenario::PlymouthCommand => text_from = Some(plymouth_command(boot)?),
        Scenario::Emergency => {
            boot.type_text(&format!("{}\n", setup::PASSPHRASE))?;
            let (_, gone) = boot.agent_line(Duration::from_secs(30), |line| line.starts_with("gone ").then_some(()))?;
            text_from = Some(gone);
            let readable =
                boot.screen(Duration::from_secs(60), "the emergency shell", |picture| boot.console(picture) > SOME)?;
            boot.snap("emergency")?;
            boot.note(&format!(
                "The emergency shell could be read {:.1} s after the disk was unlocked.",
                readable.saturating_sub(gone).as_secs_f64()
            ));
            if boot.in_real_root() {
                bail!("the root was mounted after all");
            }
            // The shell takes keys: Enter for sulogin's "system maintenance",
            // then a command that writes to the serial port.
            thread::sleep(Duration::from_secs(1));
            boot.type_text("\n")?;
            thread::sleep(Duration::from_secs(1));
            let from = boot.serial.all().len();
            boot.type_text("echo mlem-vm-$((6*7)) >/dev/ttyS0\n")?;
            boot.serial
                .wait_for(from, Duration::from_secs(10), |line| line.contains("mlem-vm-42").then_some(()))
                .context("a command typed in the emergency shell did not run")?;
            boot.snap("emergency-used")?;
            boot.note("A command typed on the keyboard ran in the emergency shell.");
            let log = boot.journal("mlem-log");
            if !log.lines().any(|line| line.contains("mlemd") && line.contains(": done")) {
                bail!("mlemd did not leave by itself before the emergency shell");
            }
        }
        Scenario::NoQuit => {
            let (_, unlocked) = boot.unlock_at(setup::PASSPHRASE)?;
            let readable = boot.screen(Duration::from_secs(90), "a getty", |picture| boot.console(picture) > SOME)?;
            // Text is allowed only once mlem-quit-late.service may have acted;
            // before, it fails below anyway. The screen is looked at every
            // 20 ms: the getty may have come a picture before `readable`.
            text_from = Some(unlocked + Duration::from_secs(25));
            boot.snap("getty")?;
            let after = readable.saturating_sub(unlocked);
            boot.note(&format!("A getty could be read {:.1} s after the real root.", after.as_secs_f64()));
            // mlem-quit-late.service waits 30 s, from a little after the real root.
            if after < Duration::from_secs(25) {
                bail!("Mlem left before mlem-quit-late.service could have told it to");
            }
            boot.left()?;
        }
        Scenario::ToGetty => {
            boot.unlock(setup::PASSPHRASE)?;
            thread::sleep(Duration::from_secs(1));
            boot.agent.send("release-quit")?;
            let (_, released) =
                boot.agent_line(Duration::from_secs(5), |line| (line == "quit-released").then_some(()))?;
            text_from = Some(released);
            let readable =
                boot.screen(Duration::from_secs(20), "a login prompt", |picture| boot.console(picture) > SOME)?;
            boot.snap("getty")?;
            boot.note(&format!(
                "The login prompt could be read {:.0} ms after plymouth-quit.service was let go.",
                ms(readable.saturating_sub(released))
            ));
            boot.left()?;
        }
        Scenario::Try => {
            boot.unlock(setup::PASSPHRASE)?;
            thread::sleep(Duration::from_secs(1));
            boot.agent.send("release-quit")?;
            let (_, released) =
                boot.agent_line(Duration::from_secs(5), |line| (line == "quit-released").then_some(()))?;
            // From here on, the console may be seen.
            text_from = Some(released);
            let deadline = Instant::now() + Duration::from_secs(20);
            while boot.mlem_state()?.0 == "active" {
                if Instant::now() > deadline {
                    bail!("Mlem was still there 20 s after plymouth-quit.service was let go");
                }
                thread::sleep(Duration::from_millis(500));
            }
            boot.left()?;
            boot.screen(Duration::from_secs(20), "a login prompt", |picture| count_console(picture) > SOME)?;
            boot.try_out()?;
        }
        Scenario::ToMrrp => {
            if !Path::new(MRRP_UNIT).exists() {
                bail!("Mrrp is not installed on this computer ({MRRP_UNIT})");
            }
            boot.agent.send("watch-record")?;
            let greeter = boot.until_greeter(bridge.as_ref(), prompt)?;
            text_from = Some(greeter);
            monitor_until = Some(greeter);
            // The tester's password: a login, as on a real machine.
            boot.type_text("mrrp\n")?;
            let deadline = Instant::now() + Duration::from_secs(20);
            while boot.mlem_state()?.0 == "active" {
                if Instant::now() > deadline {
                    bail!("Mlem was still there 20 s after Mrrp's login screen");
                }
                thread::sleep(Duration::from_millis(500));
            }
            boot.left()?;
            fs::write(boot.running.dir.join("journal.log"), boot.journal("journal"))?;
            let log = boot.journal("mlem-log");
            let answered = deactivate_answered(&log).context("mlemd's journal has no answered deactivate")?;
            boot.note(&format!(
                "Mrrp's login screen came; deactivate was answered in {:.1} ms (journald's clock), and Mlem left at quit.",
                answered.as_secs_f64() * 1000.0
            ));
            if answered > Duration::from_millis(20) {
                bail!("deactivate was answered in {:.1} ms, more than 20 ms", answered.as_secs_f64() * 1000.0);
            }
            boot.check_record()?;
            boot.mlem_log()?;
        }
        Scenario::TwoDisks => two_disks(boot)?,
        Scenario::Token => token(boot)?,
        Scenario::Fido2Message => fido2_message(boot)?,
        Scenario::Update => {
            boot.unlock(setup::PASSPHRASE)?;
            // /usr/bin/plymouth is mounted with local-fs.target.
            thread::sleep(Duration::from_secs(2));
            // As PackageKit's offline update says them.
            expect(boot.plymouth(&["change-mode", "--updates"])?, 0, "change-mode --updates")?;
            expect(boot.plymouth(&["system-update", "--progress=40"])?, 0, "system-update")?;
            expect(boot.plymouth(&["display-message", "--text=Installing 3 of 7 packages"])?, 0, "display-message")?;
            boot.screen(Duration::from_secs(5), "the update's progress", |picture| count(picture, DIM) > SOME)?;
            boot.snap("update")?;
            boot.note("change-mode --updates, its progress and a message were on screen.");
            // The outputs off, and QEMU's own words on the screen.
            text_from = Some(boot.shut_down("reboot", "the update")?);
        }
        Scenario::Reboot | Scenario::Poweroff => {
            boot.unlock(setup::PASSPHRASE)?;
            thread::sleep(Duration::from_secs(1));
            boot.agent.send("release-quit")?;
            let (_, released) =
                boot.agent_line(Duration::from_secs(5), |line| (line == "quit-released").then_some(()))?;
            // A getty from now on, until mlemd is back.
            text_from = Some(released);
            let deadline = Instant::now() + Duration::from_secs(20);
            while boot.mlem_state()?.0 != "inactive" {
                if Instant::now() > deadline {
                    bail!("Mlem was still there 20 s after plymouth-quit.service was let go");
                }
                thread::sleep(Duration::from_millis(500));
            }
            boot.check_saved()?;
            let (command, phase) = if scenario == Scenario::Reboot {
                ("reboot", "\"Restarting\"")
            } else {
                ("poweroff", "\"Powering off\"")
            };
            boot.shut_down(command, phase)?;
        }
        Scenario::NoGpu => unreachable!(),
    }
    // A moment for whatever comes next to reach the screen.
    thread::sleep(Duration::from_secs(2));
    if scenario.chain() {
        boot.check_monitor(monitor_until)?;
    }
    let film = boot.camera.as_ref().map(Camera::film).unwrap_or_default();
    match handed {
        Some(_) if crate::vm::is_converted(&boot.theme) => boot.note(
            "A converted Plymouth theme may draw in the console's colours, as spinner's logo does: the screen was not checked for text.",
        ),
        Some(handed) => check_no_text(&film, handed, text_from, &mut boot.notes)?,
        None => boot.note("Catnip's hand-over is not in the serial log: the screen was not checked for text."),
    }
    Ok(())
}

/// `two-disks`: after the switch, `second` and `third` ask at once, and
/// `same` nothing: systemd tries the root's passphrase, which it kept in the
/// kernel's keyring, first. Each that asks is answered on Mlem's prompt.
fn two_disks(boot: &mut Boot) -> Result<()> {
    let from = boot.agent.all().len();
    boot.unlock(setup::PASSPHRASE)?;
    let disk = |message: &str| ["same", "second", "third"].into_iter().find(|name| message.contains(name));
    // The requests of the real root: their files, by disk.
    let mut asked: Vec<(String, &str)> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(60);
    while asked.len() < 2 {
        if Instant::now() > deadline {
            bail!("only {asked:?} asked within 60 s of the real root");
        }
        for (_, line) in &boot.agent.all()[from..] {
            let Some((file, message)) = line.strip_prefix("asked ").and_then(|rest| rest.split_once(' ')) else {
                continue;
            };
            if let Some(name) = disk(message)
                && !asked.iter().any(|(known, _)| known == file)
            {
                if name == "same" {
                    bail!("the disk with the root's passphrase asked again: {message:?}");
                }
                asked.push((file.to_owned(), name));
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
    let gone =
        |boot: &Boot, file: &str| boot.agent.all()[from..].iter().any(|(_, line)| line == &format!("gone {file}"));
    if asked.iter().any(|(file, _)| gone(boot, file)) {
        bail!("{asked:?} did not ask at once");
    }
    boot.screen(Duration::from_secs(10), "Mlem's prompt for the disks", |picture| count(picture, TEXT) > SOME)?;
    boot.snap("two-requests")?;
    boot.note(&format!("{} and {} asked at once after the switch.", asked[0].1, asked[1].1));
    for round in 0..2 {
        let waiting: Vec<&(String, &str)> = asked.iter().filter(|(file, _)| !gone(boot, file)).collect();
        let Some((file, _)) = waiting.first().copied() else { break };
        let file = file.clone();
        if round > 0 {
            boot.screen(Duration::from_secs(10), "the second prompt", |picture| count(picture, TEXT) > SOME)?;
        }
        boot.type_text(&format!("{}\n", setup::MORE_PASSPHRASE))?;
        let deadline = Instant::now() + Duration::from_secs(20);
        while asked.iter().filter(|(file, _)| gone(boot, file)).count() <= round {
            if Instant::now() > deadline {
                bail!("{file} stayed after its passphrase was typed");
            }
            thread::sleep(Duration::from_millis(100));
        }
        // The other may go by itself: systemd keeps what was typed.
        thread::sleep(Duration::from_secs(1));
    }
    for name in ["same", "second", "third"] {
        let state = boot.unit_state(&format!("systemd-cryptsetup@{name}.service"))?;
        if state != "active" {
            bail!("systemd-cryptsetup@{name}.service is {state}");
        }
    }
    boot.note("The three disks are open, and the one with the root's passphrase asked nothing.");
    boot.screen(Duration::from_secs(5), "the prompt gone", |picture| count(picture, TEXT) == 0)?;
    Ok(())
}

/// `token`: the TPM opens `tpm` without a request, and `moved`, whose PCR
/// is not what it was sealed to, asks for its recovery key, which opens it.
fn token(boot: &mut Boot) -> Result<()> {
    let key = setup::recovery_key(&target_dir().join("vm"), "moved")?;
    let from = boot.agent.all().len();
    boot.unlock(setup::PASSPHRASE)?;
    let switched = boot.agent.all().iter().find(|(_, line)| line == "real-root").map(|(at, _)| *at);
    let deadline = Instant::now() + Duration::from_secs(60);
    let (at, file, message) = loop {
        if Instant::now() > deadline {
            bail!("moved asked nothing within 60 s of the real root");
        }
        let mut found = None;
        for (at, line) in &boot.agent.all()[from..] {
            let Some((file, message)) = line.strip_prefix("asked ").and_then(|rest| rest.split_once(' ')) else {
                continue;
            };
            if message.contains("tpm") {
                bail!("the disk the TPM opens asked: {message:?}");
            }
            if message.contains("moved") {
                found = Some((*at, file.to_owned(), message.to_owned()));
            }
        }
        if let Some(found) = found {
            break found;
        }
        thread::sleep(Duration::from_millis(100));
    };
    // What mlem-core reads as a recovery key (crates/mlem-core/src/ask.rs).
    if !message.contains("recovery key") || message.contains("passphrase") {
        bail!("moved asked for something else than its recovery key: {message:?}");
    }
    let after = switched.map_or(String::new(), |switched| {
        format!(", {:.1} s after the switch", at.saturating_sub(switched).as_secs_f64())
    });
    boot.note(&format!("moved asked {message:?}{after}."));
    boot.screen(Duration::from_secs(10), "Mlem's prompt for the recovery key", |picture| count(picture, TEXT) > SOME)?;
    boot.snap("recovery-key")?;
    boot.wait_active("systemd-cryptsetup@tpm.service", Duration::from_secs(20))?;
    boot.note("tpm was opened by the TPM, and asked nothing.");
    boot.type_text(&format!("{key}\n"))?;
    let gone = format!("gone {file}");
    boot.agent_line(Duration::from_secs(20), |line| (line == gone).then_some(()))
        .with_context(|| format!("{file} stayed after the recovery key was typed"))?;
    // The request goes when systemd-cryptsetup has the key, before it has
    // opened the disk with it.
    boot.wait_active("systemd-cryptsetup@moved.service", Duration::from_secs(10))?;
    boot.note(&format!("Its recovery key, {} characters typed, opened moved.", key.len()));
    boot.screen(Duration::from_secs(5), "the prompt gone", |picture| count(picture, TEXT) == 0)?;
    Ok(())
}

/// systemd-cryptsetup's message for a FIDO2 token, as its
/// `plymouth_send_msg` writes it to the socket: `M` with the text, then
/// `A` to pause the progress, or `a` to go on, in one packet.
fn plymouth_message(text: &str, pause: bool) -> String {
    let mut bytes = vec![b'M', 2, u8::try_from(text.len() + 1).expect("a short message")];
    bytes.extend_from_slice(text.as_bytes());
    bytes.extend_from_slice(&[0, if pause { b'A' } else { b'a' }, 0]);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `fido2-message`: in the real root, with Mlem still there, the message
/// that asks for the token to be touched, then the empty one that hides it
/// once it was (src/shared/libfido2-util.c, and plymouth_hide_message).
fn fido2_message(boot: &mut Boot) -> Result<()> {
    boot.unlock(setup::PASSPHRASE)?;
    boot.screen(Duration::from_secs(5), "the prompt gone", |picture| count(picture, TEXT) == 0)?;
    thread::sleep(Duration::from_secs(1));
    let touch = "Please confirm presence on security token to unlock.";
    for (bytes, what, shown) in [
        (plymouth_message(touch, true), "the touch prompt", true),
        (plymouth_message("", false), "the touch prompt gone", false),
    ] {
        boot.agent.send(&format!("send {bytes}"))?;
        let (answer, _) =
            boot.agent_line(Duration::from_secs(5), |line| line.strip_prefix("sent ").map(str::to_owned))?;
        if !answer.starts_with("06") {
            bail!("Plymouth's socket answered {answer:?} to the message, not ACK");
        }
        boot.screen(Duration::from_secs(5), what, |picture| (count(picture, TEXT) > SOME) == shown)?;
        if shown {
            boot.snap("touch")?;
        }
    }
    boot.note("The token's message was a prompt without a field, and the empty message took it away.");
    Ok(())
}

/// `plymouth-command`: each option, in the real root, with Mlem holding the
/// display; `quit` last. Returns when the console was given back the first
/// time, from which on console text is allowed.
fn plymouth_command(boot: &mut Boot) -> Result<Duration> {
    boot.unlock(setup::PASSPHRASE)?;
    // /usr/bin/plymouth is mounted with local-fs.target.
    thread::sleep(Duration::from_secs(2));
    for (arguments, wanted) in [
        (&["--ping"][..], 0),
        (&["--has-active-vt"], 0),
        (&["update", "--status=plymouth-command"], 0),
        (&["--update=plymouth-command"], 0),
        (&["--sysinit"], 0),
        (&["update-root-fs", "--read-write"], 0),
        (&["update-root-fs", "--new-root-dir=/"], 0),
        (&["pause-progress"], 0),
        (&["unpause-progress"], 0),
        (&["system-update", "--progress=42"], 0),
        (&["change-mode", "--updates"], 0),
        (&["change-mode", "--boot-up"], 0),
        (&["report-error"], 0),
        // NAK: the bundle is read once.
        (&["reload"], 1),
        (&["watch-keystroke", "--keys=y"], 1),
        (&["frobnicate"], 1),
    ] {
        let (status, printed) = boot.plymouth(arguments)?;
        if status != wanted {
            bail!("plymouth {} ended with {status}, not {wanted}: {printed:?}", arguments.join(" "));
        }
    }
    boot.note("The options that only tell Mlem something were answered; reload, watch-keystroke and a mistake failed.");

    let text = "--text=A message from the scenario";
    expect(boot.plymouth(&["display-message", text])?, 0, "display-message")?;
    boot.screen(Duration::from_secs(5), "the message", |picture| count(picture, TEXT) > SOME)?;
    boot.snap("message")?;
    expect(boot.plymouth(&["hide-message", text])?, 0, "hide-message")?;
    boot.screen(Duration::from_secs(5), "the message gone", |picture| count(picture, TEXT) == 0)?;
    boot.note("display-message showed its text, and hide-message took it away.");

    for (arguments, what) in [
        (&["ask-question", "--prompt=What is the name of the cat?"][..], "the question"),
        (&["ask-for-password", "--prompt=A password for the scenario"], "the password's prompt"),
    ] {
        let id = boot.start_plymouth(arguments)?;
        boot.screen(Duration::from_secs(5), what, |picture| count(picture, TEXT) > SOME)?;
        boot.snap(arguments[0])?;
        boot.type_text("mlem\n")?;
        let (status, printed) = boot.ran(id, Duration::from_secs(10))?;
        if (status, printed.as_str()) != (0, "mlem") {
            bail!("plymouth {} ended with {status}, printing {printed:?}", arguments[0]);
        }
    }
    let id = boot.start_plymouth(&[
        "ask-for-password",
        "--prompt=Two tries",
        "--command=/usr/bin/false",
        "--number-of-tries=2",
    ])?;
    boot.screen(Duration::from_secs(5), "the prompt", |picture| count(picture, TEXT) > SOME)?;
    boot.type_text("mlem\n")?;
    boot.screen(Duration::from_secs(5), "\"Wrong answer\"", |picture| count(picture, ERROR) > SOME)?;
    boot.snap("second-try")?;
    boot.type_text("mlem\n")?;
    expect(boot.ran(id, Duration::from_secs(10))?, 1, "ask-for-password --command=/usr/bin/false")?;
    boot.note("ask-question and ask-for-password printed what was typed; with a command that fails, it asked twice and failed.");

    // systemd's console agent has put the VT in text mode by now (mlemd's
    // vt_after): deactivate puts it back in graphics mode.
    expect(boot.plymouth(&["deactivate"])?, 0, "deactivate")?;
    expect(boot.plymouth(&["--has-active-vt"])?, 1, "--has-active-vt after deactivate")?;
    boot.vt(true)?;
    expect(boot.plymouth(&["reactivate"])?, 0, "reactivate")?;
    expect(boot.plymouth(&["--has-active-vt"])?, 0, "--has-active-vt after reactivate")?;
    boot.note("deactivate left the VT in graphics mode; --has-active-vt followed it and reactivate.");

    // The console may be seen before plymouth has ended: from the moment it is run.
    let hidden = boot.running.started.elapsed();
    expect(boot.plymouth(&["hide-splash"])?, 0, "hide-splash")?;
    boot.vt(false)?;
    expect(boot.plymouth(&["show-splash"])?, 0, "show-splash")?;
    boot.vt(true)?;
    boot.note("hide-splash gave the console back, and show-splash took it again.");

    let wait = boot.start_plymouth(&["--wait"])?;
    thread::sleep(Duration::from_millis(500));
    if boot.agent.all().iter().any(|(_, line)| line.starts_with(&format!("ran {wait} "))) {
        bail!("plymouth --wait ended while Mlem was still there");
    }
    expect(boot.plymouth(&["quit"])?, 0, "quit")?;
    expect(boot.ran(wait, Duration::from_secs(5))?, 0, "--wait")?;
    expect(boot.plymouth(&["--ping"])?, 1, "--ping after quit")?;
    boot.vt(false)?;
    boot.left()?;
    boot.note("quit ended Mlem and --wait with it, and gave the console back; --ping failed after.");
    Ok(hidden)
}

/// Mrrp's unit, where its package puts it.
const MRRP_UNIT: &str = "/usr/lib/systemd/system/mrrp.service";

/// From mlemd's journal: how long the first `deactivate` took to be
/// answered, as journald stamped the lines.
/// When the first line of mlemd's journal (`short-monotonic`) at or after
/// `after` seconds says `text`, in seconds.
fn journal_at(log: &str, text: &str, after: f64) -> Option<f64> {
    log.lines().filter(|line| line.contains(text)).filter_map(journal_time).find(|at| *at >= after)
}

/// When mlemd saw a killed renderer go: by its socket, which closes first,
/// or by its end.
fn killed_at(log: &str, pid: &str) -> Option<f64> {
    let seen = ["has ended", "closed its socket"].map(|what| journal_at(log, &format!("renderer {pid} {what}"), 0.0));
    seen.into_iter().flatten().reduce(f64::min)
}

fn journal_time(line: &str) -> Option<f64> {
    line.strip_prefix('[')?.split(']').next()?.trim().parse().ok()
}

fn deactivate_answered(log: &str) -> Option<Duration> {
    let (asked, answered) = deactivate_times(log)?;
    Some(Duration::from_secs_f64((answered - asked).max(0.0)))
}

/// When `deactivate` was asked and when it was answered, on the VM's clock.
fn deactivate_times(log: &str) -> Option<(f64, f64)> {
    let (asked, connection) = log.lines().find_map(|line| {
        let connection = line.split("event Plymouth { connection: ").nth(1)?.strip_suffix(", request: Deactivate }")?;
        Some((journal_time(line)?, connection.to_owned()))
    })?;
    let reply = format!("action Reply {{ connection: {connection}, reply: Ack }}");
    let answered = log.lines().find(|line| line.ends_with(&reply)).and_then(journal_time)?;
    Some((asked, answered))
}

fn expect((status, printed): (i32, String), wanted: i32, what: &str) -> Result<()> {
    if status != wanted {
        bail!("plymouth {what} ended with {status}, not {wanted}: {printed:?}");
    }
    Ok(())
}

/// From Catnip's hand-over on, and until `until`, no picture shows console
/// text, unless it is the picture of the hand-over itself.
fn check_no_text(film: &Film, handed: Duration, until: Option<Duration>, notes: &mut String) -> Result<()> {
    let until = until.unwrap_or(Duration::MAX);
    let reference = film.at(handed).map(|frame| film.picture(frame).clone());
    let mut changes = 0;
    for frame in film.frames().iter().filter(|frame| frame.at >= handed && frame.at < until) {
        let picture = film.picture(frame);
        if reference.as_ref().is_some_and(|reference| Arc::ptr_eq(reference, picture) || **reference == **picture) {
            continue;
        }
        changes += 1;
        // The handoff frame's own pixels are not text, whatever their colour:
        // the firmware's logo has some of the console's.
        let text = reference
            .as_deref()
            .map_or_else(|| count_console(picture), |reference| new_console_unmoved(picture, reference));
        if text > SOME {
            bail!(
                "console text on screen at {:.0} ms ({text} pixels of the console's colours; {})",
                ms(frame.at),
                picture.describe()
            );
        }
    }
    let _ =
        writeln!(notes, "- No console text from Catnip's hand-over at {:.0} ms on, in {changes} pictures.", ms(handed));
    Ok(())
}

fn count(picture: &Picture, colour: Rgb) -> usize {
    count_above(picture, colour, 1.0)
}

/// The same in the rows above `part` of the picture's height.
fn count_above(picture: &Picture, colour: Rgb, part: f64) -> usize {
    let colour = [colour.0, colour.1, colour.2];
    let rows = (f64::from(picture.height) * part) as usize;
    let end = (rows * picture.width as usize * 3).min(picture.rgb.len());
    picture.rgb[..end].as_chunks::<3>().0.iter().filter(|pixel| **pixel == colour).count()
}

/// Pixels of the console's palette, black left out, where `picture`
/// differs from `reference`.
fn new_console(picture: &Picture, reference: &Picture) -> usize {
    if (picture.width, picture.height) != (reference.width, reference.height) {
        return count_console(picture);
    }
    let palette: Vec<[u8; 3]> = CONSOLE.iter().map(|colour| [colour.0, colour.1, colour.2]).collect();
    picture
        .rgb
        .as_chunks::<3>()
        .0
        .iter()
        .zip(reference.rgb.as_chunks::<3>().0)
        .filter(|(pixel, before)| pixel != before && palette.contains(pixel))
        .count()
}

/// How far a theme may move the bridge frame's picture up or down, in rows.
const MOVED: usize = 240;

/// As [`new_console`], but a pixel is left out if `reference` has its colour
/// in the same column, up to [`MOVED`] rows away: a theme may move the
/// bridge frame's picture, as `rise` does, and the test firmware's logo is
/// mostly white. A line of text is far wider than a logo, so most of it is
/// still counted. Counting colours instead would miss white text where the
/// logo was white *(VM)*.
fn new_console_unmoved(picture: &Picture, reference: &Picture) -> usize {
    if (picture.width, picture.height) != (reference.width, reference.height) {
        return count_console(picture);
    }
    let palette: Vec<[u8; 3]> = CONSOLE.iter().map(|colour| [colour.0, colour.1, colour.2]).collect();
    let (width, height) = (picture.width as usize, picture.height as usize);
    let now = picture.rgb.as_chunks::<3>().0;
    let before = reference.rgb.as_chunks::<3>().0;
    let mut text = 0;
    for (index, (pixel, was)) in now.iter().zip(before).enumerate() {
        if pixel == was || !palette.contains(pixel) {
            continue;
        }
        let (x, y) = (index % width, index / width);
        let rows = y.saturating_sub(MOVED)..(y + MOVED + 1).min(height);
        if !rows.into_iter().any(|row| before[row * width + x] == *pixel) {
            text += 1;
        }
    }
    text
}

/// Pixels of the console's palette, black left out.
fn count_console(picture: &Picture) -> usize {
    let palette: Vec<[u8; 3]> = CONSOLE.iter().map(|colour| [colour.0, colour.1, colour.2]).collect();
    picture.rgb.as_chunks::<3>().0.iter().filter(|pixel| palette.contains(pixel)).count()
}

impl Boot {
    /// Pixels of the console's palette that were not on screen at Catnip's
    /// handoff: the firmware's logo has some.
    fn console(&self, picture: &Picture) -> usize {
        self.handoff_frame.as_deref().map_or_else(|| count_console(picture), |frame| new_console(picture, frame))
    }

    fn note(&mut self, text: &str) {
        let _ = writeln!(self.notes, "- {text}");
    }

    fn in_real_root(&self) -> bool {
        self.agent.all().iter().any(|(_, line)| line == "real-root")
    }

    /// The boot's journal so far (`journal`), or mlem.service's (`mlem-log`),
    /// as the agent sends it.
    fn journal(&self, command: &str) -> String {
        if self.stopped {
            return "(the VM had stopped)\n".to_owned();
        }
        let from = self.agent.all().len();
        if self.agent.send(command).is_err() {
            return String::new();
        }
        let Some((end, _, ())) =
            self.agent.wait_for(from, Duration::from_secs(10), |line| (line == "logged").then_some(()))
        else {
            return "(the agent sent no journal)\n".to_owned();
        };
        let lines = self.agent.all();
        lines[from..end]
            .iter()
            .filter_map(|(_, line)| line.strip_prefix("log "))
            .map(|line| format!("{line}\n"))
            .collect()
    }

    /// When Catnip handed over to the kernel, on the camera's clock: its
    /// handoff frame is on screen by then.
    fn handed_over(&self) -> Option<Duration> {
        let serial = self.serial.all();
        let line = |text: &str| serial.iter().find(|(_, line)| line.contains(text)).map(|(at, _)| *at);
        line("CATNIP:EVENT handoff ").map(|at| at + chain::SETTLED).or_else(|| line("handing over at"))
    }

    /// A file of the VM, as the agent reads it.
    fn cat(&mut self, path: &str) -> Result<Vec<u8>> {
        self.agent.send(&format!("cat {path}"))?;
        let prefix = format!("cat {path} ");
        let (hex, _) =
            self.agent_line(Duration::from_secs(10), |line| line.strip_prefix(&prefix).map(str::to_owned))?;
        Ok(from_hex(&hex))
    }

    /// M3's checks of the bridge frame, before the prompt came at `prompt`
    /// (docs/development/testing.md, `catnip-*`, `no-catnip` and
    /// `mode-change`): Catnip's handoff frame is on screen as its event
    /// says, Mlem lit the real driver's output in Catnip's mode, and drew
    /// its bridge frame there before the prompt, and nothing else was seen.
    /// Returns Mlem's bridge frame.
    fn check_bridge(&mut self, scenario: Scenario, prompt: Duration) -> Result<Picture> {
        let log = chain::MlemLog::parse(&self.journal("mlem-log"));
        log.check_no_mode_set()?;
        let clock = chain::Clock::from_agent(&self.agent.all()).context("the agent said nothing of its clock")?;
        let event = chain::CatnipFrame::find(&self.serial.all());
        let mut pictures = chain::Pictures::default();
        if scenario != Scenario::NoCatnip {
            pictures.theme = chain::Pictures::theme(&self.running.dir.join("esp"))?;
        }
        // The firmware's logo: for "firmware" and without Catnip, and to know
        // when the film starts to show it.
        let image = self.cat("/sys/firmware/acpi/bgrt/image")?;
        let x = String::from_utf8_lossy(&self.cat("/sys/firmware/acpi/bgrt/xoffset")?).into_owned();
        let y = String::from_utf8_lossy(&self.cat("/sys/firmware/acpi/bgrt/yoffset")?).into_owned();
        pictures.bgrt = Some(chain::Pictures::bgrt(&image, &x, &y)?);
        let (id, real) = log.real().context("mlemd found no output of the real driver")?;
        let (first, mode_set) = real.first_frame.with_context(|| format!("mlemd drew nothing on output {id}"))?;
        let drawn = clock.camera(first);
        self.note(&format!(
            "mlemd's bridge frame: {}.",
            log.bridge.last().map_or("(its journal does not say)", String::as_str)
        ));
        self.note(&format!(
            "mlemd lit output {id} ({}, {}x{}) at {:.0} ms, {}; the prompt came at {:.0} ms.",
            real.name,
            real.size.0,
            real.size.1,
            chain::ms(drawn),
            if mode_set { "with a mode-set" } else { "without one" },
            chain::ms(prompt)
        ));
        // A theme comes in over the bridge frame: until then it is there.
        // Its first frame is close to the bridge frame, and may be on the
        // film a little before the journal's time for it.
        let (until, end) = match log.theme().map(|at| clock.camera(at).saturating_sub(chain::SETTLED)) {
            Some(theme) if theme < prompt => (theme, "the theme"),
            _ => (prompt, "the prompt"),
        };
        let film = self.camera.as_ref().context("there is no camera on this boot")?.film();
        let Some(event) = event else {
            // OVMF's own screen, then the firmware's logo as Mlem draws it.
            let (logo, at) = pictures.bgrt.as_ref().context("the VM has no BGRT")?;
            let mlem = chain::frame(Rgb(0, 0, 0), Some((logo, *at)), real.size);
            if !log.bridge.last().is_some_and(|bridge| bridge.starts_with("the firmware's")) {
                bail!("mlemd's bridge frame is not the firmware's logo");
            }
            // The prompt may come too soon after mlemd's first frame for the camera.
            let frames = if drawn + chain::SETTLED < until {
                chain::check_sequence(&film, drawn + chain::SETTLED, until, &[("the firmware's logo", &mlem)])?
            } else {
                0
            };
            let before = film.at(drawn.saturating_sub(chain::SETTLED)).map(|frame| film.picture(frame).clone());
            let differ = before.and_then(|before| before.compare(&mlem)).map_or(0, |difference| difference.pixels);
            self.note(&format!(
                "From mlemd's first frame to {end}, {frames} pictures, each the firmware's logo at {},{} as Mlem draws it; \
                 OVMF's own screen before differed in {differ} pixels.",
                at.0, at.1
            ));
            return Ok(mlem);
        };
        let catnip = chain::catnip_frame(&event, &pictures)?;
        let mlem = if scenario == Scenario::CatnipMismatch {
            chain::frame(event.colour, None, event.mode)
        } else {
            catnip.clone()
        };
        if real.size != event.mode {
            let card = real.card.rsplit('/').next().unwrap_or_default();
            let modes = self.cat(&format!("/sys/class/drm/{card}-{}/modes", real.name)).unwrap_or_default();
            let modes: Vec<String> = String::from_utf8_lossy(&modes).lines().map(str::to_owned).collect();
            bail!(
                "mlemd lit {}x{}, and Catnip's mode was {}x{}; {} offers {}",
                real.size.0,
                real.size.1,
                event.mode.0,
                event.mode.1,
                real.name,
                modes.join(" ")
            );
        }
        let seen = film.at(event.at + chain::SETTLED).map(|frame| film.picture(frame).clone());
        match seen.as_ref().and_then(|seen| catnip.compare(seen)) {
            None if seen.is_some() => {}
            None => bail!("the camera saw nothing at Catnip's handoff"),
            Some(difference) => {
                if let Some(seen) = &seen {
                    seen.save(&self.running.dir.join("catnip-seen.png"))?;
                    catnip.save(&self.running.dir.join("catnip-expected.png"))?;
                }
                bail!("Catnip's handoff frame is not as its event says: {} pixels differ", difference.pixels);
            }
        }
        // From the firmware's logo, where the BGRT says, to Catnip's frame:
        // nothing black. A change of mode in Catnip clears the screen, and
        // is Catnip's to make.
        let (logo, at) = pictures.bgrt.as_ref().context("the VM has no BGRT")?;
        let first = film
            .frames()
            .iter()
            .position(|frame| chain::shows(film.picture(frame), logo, *at))
            .context("the camera never saw the firmware's logo")?;
        let before: Vec<_> =
            film.frames()[first..].iter().filter(|frame| frame.at < event.at + chain::SETTLED).collect();
        if scenario != Scenario::ModeChange
            && let Some(black) = before.iter().find(|frame| film.picture(frame).is_solid([0, 0, 0]))
        {
            bail!("a black picture at {:.0} ms, between the firmware's logo and Catnip's frame", chain::ms(black.at));
        }
        self.note(&format!(
            "From the firmware's logo at {:.0} ms to Catnip's frame, {} pictures{}.",
            chain::ms(film.frames()[first].at),
            before.len(),
            if scenario == Scenario::ModeChange { "" } else { ", none black" }
        ));
        let frames = if event.at + chain::SETTLED < until {
            chain::check_sequence(
                &film,
                event.at + chain::SETTLED,
                until,
                &[("Catnip's handoff frame", &catnip), ("Mlem's bridge frame", &mlem)],
            )?
        } else {
            0
        };
        if scenario == Scenario::CatnipMismatch {
            if !log.bridge.last().is_some_and(|bridge| bridge.starts_with("Catnip's") && !bridge.contains("picture")) {
                bail!("mlemd's bridge frame is not Catnip's colour alone");
            }
            self.note(&format!(
                "From the handoff to {end}, {frames} pictures: Catnip's frame, or Catnip's colour alone."
            ));
        } else {
            self.note(&format!(
                "Catnip's handoff frame ({}x{}, {}) was on screen as its event says; from the handoff to \
                 {end}, {frames} pictures, each Catnip's frame.",
                event.mode.0,
                event.mode.1,
                event
                    .picture
                    .as_ref()
                    .map_or("no picture".to_owned(), |(source, rect)| format!("{source}'s picture at {rect}"))
            ));
        }
        Ok(mlem)
    }

    /// Once the prompt has gone, the screen shows Mlem's bridge frame, drawn
    /// on the real driver's output: `mlem`, pixel for pixel, which is
    /// Catnip's handoff frame but in `catnip-mismatch`.
    fn check_bridge_after(&mut self, scenario: Scenario, mlem: &Picture) -> Result<()> {
        if self.theme != "plain" {
            self.note("Once the prompt had gone, the theme stayed: the bridge frame is not compared after it.");
            return Ok(());
        }
        let gone = self.screen(Duration::from_secs(10), "the prompt gone", |picture| count(picture, TEXT) == 0)?;
        thread::sleep(Duration::from_secs(1));
        let camera = self.camera.as_ref().context("there is no camera on this boot")?;
        let now = camera.now().map_or(gone, |(frame, _)| frame.at) + Duration::from_millis(1);
        let frames = chain::check_sequence(&camera.film(), gone, now, &[("Mlem's bridge frame", mlem)]);
        self.snap("bridge")?;
        let frames = frames?;
        let what = match scenario {
            Scenario::CatnipMismatch => "Catnip's colour alone",
            Scenario::NoCatnip => "the firmware's logo where the BGRT says",
            _ => "the same as Catnip's handoff frame",
        };
        self.note(&format!(
            "Once the prompt had gone, Mlem's bridge frame was {what}, pixel for pixel, in {frames} pictures."
        ));
        Ok(())
    }

    /// `late-gpu`: the prompt is on `simpledrm`; with half the passphrase
    /// typed, the real driver is loaded; the picture stays, and the rest of
    /// the passphrase unlocks.
    fn late_gpu(&mut self) -> Result<()> {
        let driver = self.running_gpu_driver();
        let log = chain::MlemLog::parse(&self.journal("mlem-log"));
        if log.real().is_some() {
            bail!("{driver} was there before the scenario loaded it");
        }
        let (first, rest) = setup::PASSPHRASE.split_at(setup::PASSPHRASE.len() / 2);
        self.type_text(first)?;
        thread::sleep(Duration::from_millis(500));
        let camera = self.camera.as_ref().context("there is no camera on this boot")?;
        let (typed, half) = camera.now().context("the camera saw nothing")?;
        self.snap("half-typed")?;
        self.agent.send(&format!("modprobe {driver}"))?;
        let (_, loaded) = self.agent_line(Duration::from_secs(30), |line| line.starts_with("loaded ").then_some(()))?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let (id, real) = loop {
            let log = chain::MlemLog::parse(&self.journal("mlem-log"));
            if let Some((id, real)) = log.real()
                && real.first_frame.is_some()
            {
                log.check_no_mode_set()?;
                break (id, real.clone());
            }
            if Instant::now() > deadline {
                bail!("mlemd drew nothing on {driver}'s output within 10 s");
            }
            thread::sleep(Duration::from_millis(200));
        };
        thread::sleep(Duration::from_secs(1));
        let camera = self.camera.as_ref().context("there is no camera on this boot")?;
        let film = camera.film();
        let now = camera.now().map_or(loaded, |(frame, _)| frame.at);
        let frames = chain::check_sequence(
            &film,
            typed.at,
            now + Duration::from_millis(1),
            &[("the prompt, half typed", &half)],
        )?;
        self.snap("after")?;
        self.note(&format!(
            "{driver} loaded at {:.0} ms; mlemd lit output {id} ({}x{}); the half-typed prompt was the same, pixel for pixel, in all {frames} pictures before and after.",
            chain::ms(loaded),
            real.size.0,
            real.size.1
        ));
        self.type_text(&format!("{rest}\n"))?;
        let (_, at) = self.agent_line(Duration::from_secs(60), |line| (line == "real-root").then_some(()))?;
        self.note(&format!(
            "The rest of the passphrase, typed after, unlocked the disk: the real root at {:.1} s.",
            at.as_secs_f64()
        ));
        Ok(())
    }

    /// The real driver of the VM's card, from the command line's blacklist.
    fn running_gpu_driver(&self) -> String {
        let serial = self.serial.all();
        serial
            .iter()
            .find_map(|(_, line)| {
                line.split("modprobe.blacklist=").nth(1)?.split_whitespace().next().map(str::to_owned)
            })
            .unwrap_or_else(|| "virtio_gpu".to_owned())
    }

    /// Types the passphrase, waits for the display manager's login screen,
    /// and checks the pictures from the prompt until then: none is a gap
    /// where `bridge` was lit, and the last before the greeter is `bridge`,
    /// Mlem's last frame. Returns when the greeter came.
    fn until_greeter(&mut self, bridge: Option<&Picture>, prompt: Duration) -> Result<Duration> {
        if !Path::new(MRRP_UNIT).exists() {
            bail!("Mrrp is not installed on this computer ({MRRP_UNIT})");
        }
        // Mlem's frame before the prompt: the bridge frame, or what was on screen.
        let camera = self.camera.as_ref().context("there is no camera on this boot")?;
        let before = camera
            .film()
            .at(prompt.saturating_sub(Duration::from_millis(1)))
            .map(|frame| camera.film().picture(frame).clone());
        let reference: Arc<Picture> = match bridge {
            Some(bridge) => Arc::new(bridge.clone()),
            None => before.context("the camera saw nothing before the prompt")?,
        };
        self.unlock(setup::PASSPHRASE)?;
        let deadline = Instant::now() + Duration::from_secs(60);
        let (greeter, _) = loop {
            let camera = self.camera.as_ref().context("there is no camera on this boot")?;
            if let Some(found) = chain::greeter(&camera.film(), prompt + Duration::from_millis(1), &reference)
                && count(&found.1, TEXT) <= SOME
            {
                break found;
            }
            if Instant::now() > deadline {
                bail!("Mrrp's login screen did not come within 60 s");
            }
            thread::sleep(Duration::from_millis(50));
        };
        thread::sleep(Duration::from_millis(500));
        self.snap("mrrp")?;
        let film = self.camera.as_ref().context("there is no camera on this boot")?.film();
        let mut seen = 0;
        for frame in film.between(prompt, greeter).iter().filter(|frame| frame.at >= prompt && frame.at < greeter) {
            seen += 1;
            let picture = film.picture(frame);
            if chain::is_gap(picture, &reference) {
                picture.save(&self.running.dir.join("gap.png"))?;
                bail!("a gap at {:.0} ms, before Mrrp's login screen: {}", chain::ms(frame.at), picture.describe());
            }
        }
        let last = film.at(greeter.saturating_sub(Duration::from_millis(1))).map(|frame| film.picture(frame).clone());
        // Mlem's last frame: the bridge frame in the plain look, which goes
        // back to it once the prompt has gone; with a theme, the theme as it
        // was when `deactivate` was answered.
        let mlems_last = if bridge.is_none() {
            // Nothing to compare with: `stall` holds mlemd at deactivate.
            None
        } else if self.theme == "plain" {
            Some(reference.clone())
        } else {
            let log = self.journal("mlem-log");
            let clock = chain::Clock::from_agent(&self.agent.all()).context("the agent said nothing of its clock")?;
            let (_, answered) = deactivate_times(&log).context("mlemd's journal has no answered deactivate")?;
            film.at(clock.camera(answered) + chain::SETTLED).map(|frame| film.picture(frame).clone())
        };
        let stayed = last.is_some() && last.as_deref() == mlems_last.as_deref();
        if bridge.is_some() && !stayed {
            if let Some(last) = &last {
                last.save(&self.running.dir.join("before-greeter.png"))?;
            }
            bail!("the picture before Mrrp's login screen was not Mlem's last frame");
        }
        self.note(&format!(
            "Mrrp's login screen at {:.1} s; from the prompt until then {seen} pictures, no gap{}.",
            greeter.as_secs_f64(),
            if stayed { ", and Mlem's last frame stayed until the greeter's first" } else { "" }
        ));
        Ok(greeter)
    }

    /// `to-mrrp`: the handoff record was written at `deactivate`, with a
    /// frame of the right size for each output, and was gone at `quit`.
    fn check_record(&mut self) -> Result<()> {
        let all = self.agent.all();
        let text = all
            .iter()
            .find_map(|(_, line)| line.strip_prefix("record ").map(from_hex))
            .context("the handoff record never appeared in /run/mlem")?;
        let text = String::from_utf8_lossy(&text).into_owned();
        fs::write(self.running.dir.join("handoff.toml"), &text)?;
        let files: Vec<(String, u64)> = all
            .iter()
            .filter_map(|(_, line)| {
                let (name, size) = line.strip_prefix("record-file ")?.split_once(' ')?;
                Some((name.to_owned(), size.parse().ok()?))
            })
            .collect();
        let mut outputs = 0;
        for block in text.split("[[outputs]]").skip(1) {
            outputs += 1;
            let value = |key: &str| {
                block.lines().find_map(|line| {
                    line.strip_prefix(key)?.trim_start().strip_prefix('=').map(|v| v.trim().to_owned())
                })
            };
            let mode = value("mode").context("an output with no mode")?;
            let numbers: Vec<u64> =
                mode.trim_matches(['[', ']']).split(',').map(|n| n.trim().parse()).collect::<Result<_, _>>()?;
            let frame = value("frame").context("an output with no frame")?;
            let frame = frame.trim_matches('"');
            let size = files.iter().find(|(name, _)| name == frame).map(|(_, size)| *size);
            if size != Some(numbers[0] * numbers[1] * 4) {
                bail!("the record's {frame} is {size:?} bytes, for a mode of {mode}");
            }
        }
        if outputs == 0 {
            bail!("the handoff record names no output");
        }
        if !all.iter().any(|(_, line)| line == "record-gone") {
            bail!("the handoff record was still there after quit");
        }
        self.note(&format!("The handoff record was there after deactivate, with {outputs} outputs and their frames, and gone after quit."));
        Ok(())
    }

    /// The monitor's log, until `until` on the camera's clock.
    fn check_monitor(&mut self, until: Option<Duration>) -> Result<()> {
        let log = fs::read_to_string(self.running.dir.join("monitor.log")).unwrap_or_default();
        let clock = chain::Clock::from_agent(&self.agent.all()).context("the agent said nothing of its clock")?;
        let until = until.map_or(f64::MAX, |until| clock.vm(until));
        let note = chain::check_monitor(&log, until)?;
        self.note(&note);
        Ok(())
    }

    /// Waits for the agent's next line that `wanted` takes, after those read
    /// so far.
    fn agent_line<T>(&mut self, timeout: Duration, wanted: impl Fn(&str) -> Option<T>) -> Result<(T, Duration)> {
        match self.agent.wait_for(self.read, timeout, |line| {
            if let Some(error) = line.strip_prefix("error ") {
                return Some(Err(error.to_owned()));
            }
            wanted(line).map(Ok)
        }) {
            Some((index, at, Ok(found))) => {
                self.read = index + 1;
                Ok((found, at))
            }
            Some((_, _, Err(error))) => bail!("the agent: {error}"),
            None => bail!("the agent said nothing it was waited for in {} s", timeout.as_secs()),
        }
    }

    /// Waits until the screen shows `what`; returns when it came.
    fn screen(&self, timeout: Duration, what: &str, shows: impl Fn(&Picture) -> bool) -> Result<Duration> {
        let camera = self.camera.as_ref().context("there is no camera on this boot")?;
        let deadline = Instant::now() + timeout;
        loop {
            if let Some((frame, picture)) = camera.now()
                && shows(&picture)
            {
                return Ok(frame.at);
            }
            if let Some(failure) = camera.failure() {
                bail!("the camera stopped: {failure}");
            }
            if Instant::now() > deadline {
                let seen = camera.now().map_or_else(|| "nothing".to_owned(), |(_, picture)| picture.describe());
                bail!("{what} did not come within {} s; the screen shows {seen}", timeout.as_secs());
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Keeps what is on screen now, as NAME.png in the run's folder.
    fn snap(&self, name: &str) -> Result<()> {
        if let Some((_, picture)) = self.camera.as_ref().and_then(Camera::now) {
            picture.save(&self.running.dir.join(format!("{name}.png")))?;
        }
        Ok(())
    }

    fn keys(&self, keys: &[&str]) -> Result<()> {
        self.running.qmp.lock().expect("nobody panics with QMP").send_keys(keys)
    }

    fn type_text(&self, text: &str) -> Result<()> {
        self.running.qmp.lock().expect("nobody panics with QMP").type_text(text)
    }

    /// `kill-renderer` and `hang-renderer`: the theme on screen, half the
    /// passphrase typed, the renderer killed or stopped; the plain look
    /// within 300 ms of mlemd seeing it go (docs/development/testing.md),
    /// unless the new renderer is quicker, then the theme again, and the
    /// rest of the passphrase.
    fn renderer_fails(&mut self, scenario: Scenario) -> Result<()> {
        let kill = scenario == Scenario::KillRenderer;
        let deadline = Instant::now() + Duration::from_secs(10);
        while journal_at(&self.journal("mlem-log"), ": the theme", 0.0).is_none() {
            if Instant::now() > deadline {
                bail!("the theme was not on screen 10 s after the prompt");
            }
            thread::sleep(Duration::from_millis(500));
        }
        let half = &setup::PASSPHRASE[..setup::PASSPHRASE.len() / 2];
        self.type_text(half)?;
        thread::sleep(Duration::from_millis(500));
        self.snap("typed")?;
        self.agent.send(if kill { "kill-renderer" } else { "stop-renderer" })?;
        let (pid, _) =
            self.agent_line(Duration::from_secs(5), |line| line.strip_prefix("renderer ").map(str::to_owned))?;
        // Back: the theme of the new renderer, after the end of the old one.
        let deadline = Instant::now() + Duration::from_secs(20);
        let (log, ended, back) = loop {
            let log = self.journal("mlem-log");
            let ended = if kill {
                killed_at(&log, &pid)
            } else {
                journal_at(&log, &format!("renderer {pid} has not answered"), 0.0)
            };
            if let Some(ended) = ended
                && let Some(back) = journal_at(&log, ": the theme", ended)
            {
                break (log, ended, back);
            }
            if Instant::now() > deadline {
                fs::write(self.running.dir.join("mlem.log"), &log)?;
                bail!("the theme did not come back within 20 s");
            }
            thread::sleep(Duration::from_millis(500));
        };
        self.snap("back")?;
        let plain = journal_at(&log, "the plain look stands in for the theme", ended).filter(|plain| *plain <= back);
        let instead = plain.unwrap_or(back);
        let started = journal_at(&log, "started, without the entry", ended).unwrap_or(f64::NAN);
        let ready = journal_at(&log, "is ready", ended).unwrap_or(f64::NAN);
        let how = if kill { "ended".to_owned() } else { format!("was stopped, and mlemd killed it at {ended:.3} s") };
        self.note(&format!(
            "The renderer {how}; a new one started {:.0} ms after, and was ready {:.0} ms after.",
            (started - ended) * 1000.0,
            (ready - ended) * 1000.0,
        ));
        match plain {
            Some(plain) => self.note(&format!(
                "The plain look took over {:.0} ms after, and the theme came back {:.0} ms after.",
                (plain - ended) * 1000.0,
                (back - ended) * 1000.0
            )),
            None => self.note(&format!(
                "The new renderer was quicker than the plain look: the theme came back {:.0} ms after.",
                (back - ended) * 1000.0
            )),
        }
        // journald's clock has milliseconds; mlemd draws at its deadline.
        if instead - ended > 0.35 {
            bail!("the screen had nothing new for {:.0} ms after the renderer went", (instead - ended) * 1000.0);
        }
        // The rest of the passphrase: what was typed before is still there.
        self.unlock(&setup::PASSPHRASE[half.len()..])?;
        self.note("The rest of the passphrase, typed after, unlocked the disk.");
        Ok(())
    }

    /// `switch-root` with a theme: the renderer of the initramfs is still
    /// there in the real root, and one killed there is started again, from
    /// the program of the initramfs, which is gone by then.
    fn renderer_crosses(&mut self) -> Result<()> {
        let log = self.journal("mlem-log");
        if journal_at(&log, "without the entry", 0.0).is_some() {
            bail!("the renderer was started again before it was killed: it did not cross to the real root");
        }
        self.agent.send("kill-renderer")?;
        let (pid, _) =
            self.agent_line(Duration::from_secs(5), |line| line.strip_prefix("renderer ").map(str::to_owned))?;
        thread::sleep(Duration::from_secs(2));
        let log = self.journal("mlem-log");
        let ended = killed_at(&log, &pid).context("mlemd did not see it go")?;
        let ready = journal_at(&log, "is ready", ended).context("no new renderer was ready in the real root")?;
        self.note(&format!(
            "The renderer crossed to the real root; killed there, a new one was ready {:.0} ms after.",
            (ready - ended) * 1000.0
        ));
        Ok(())
    }

    /// Types the passphrase and waits for the real root.
    fn unlock(&mut self, passphrase: &str) -> Result<()> {
        self.unlock_at(passphrase).map(|_| ())
    }

    fn unlock_at(&mut self, passphrase: &str) -> Result<((), Duration)> {
        self.type_text(&format!("{passphrase}\n"))?;
        let (_, at) = self.agent_line(Duration::from_secs(60), |line| (line == "real-root").then_some(()))?;
        self.note(&format!("The real root at {:.1} s.", at.as_secs_f64()));
        Ok(((), at))
    }

    /// Runs `plymouth` in the VM; returns at once, with the run's number.
    fn start_plymouth(&mut self, arguments: &[&str]) -> Result<u32> {
        let id = self.runs;
        self.runs += 1;
        self.agent.send(&format!("run {id}\t{}", arguments.join("\t")))?;
        Ok(id)
    }

    /// The exit status of run `id`, and what it printed.
    fn ran(&mut self, id: u32, timeout: Duration) -> Result<(i32, String)> {
        let prefix = format!("ran {id} ");
        let found = self.agent.wait_for(0, timeout, |line| {
            if let Some(error) = line.strip_prefix(&format!("error run {id}: ")) {
                return Some(Err(error.to_owned()));
            }
            let (status, hex) = line.strip_prefix(&prefix)?.split_once(' ').unwrap_or((line, ""));
            let bytes: Vec<u8> =
                (0..hex.len()).step_by(2).filter_map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok()).collect();
            Some(Ok((status.parse().unwrap_or(-1), String::from_utf8_lossy(&bytes).into_owned())))
        });
        match found {
            Some((_, _, Ok(ran))) => Ok(ran),
            Some((_, _, Err(error))) => bail!("plymouth could not be run: {error}"),
            None => bail!("run {id} did not end within {} s", timeout.as_secs()),
        }
    }

    /// `try`: `mlem try` with the run's theme, by its folder if the VM has
    /// it, twice.
    fn try_out(&mut self) -> Result<()> {
        let folder = format!("/share/themes/{}", self.theme);
        let theme = if root().join("themes").join(&self.theme).is_dir() { folder } else { self.theme.clone() };
        let before = self.vt_in_front()?;
        // A boot played to the end: "wrong" refused, then any passphrase.
        let started = Instant::now();
        let id = self.start_mlem(&["try", &theme])?;
        // Above the line at the bottom that says how to end it.
        self.screen(Duration::from_secs(30), "mlem try's prompt", |picture| count_above(picture, TEXT, 0.85) > SOME)?;
        let prompt = started.elapsed();
        self.snap("try")?;
        let (number, mode) = self.vt_in_front()?;
        if number < 8 || mode != "graphics" {
            bail!("mlem try's prompt is on tty{number}, in {mode} mode: not a VT of its own from tty8 on");
        }
        self.type_text("wrong\n")?;
        self.screen(Duration::from_secs(10), "\"Wrong passphrase\"", |picture| count(picture, ERROR) > SOME)?;
        self.snap("try-wrong")?;
        self.type_text("mlem\n")?;
        let (status, printed) = self.ran(id, Duration::from_secs(60))?;
        fs::write(self.running.dir.join("try.log"), &printed)?;
        if status != 0 {
            bail!("mlem try ended with {status}: {}", printed.trim());
        }
        let back = self.vt_in_front()?;
        if back != before {
            bail!(
                "tty{} in {} mode was in front before mlem try, and tty{} in {} mode after",
                before.0,
                before.1,
                back.0,
                back.1
            );
        }
        self.screen(Duration::from_secs(10), "tty1's login prompt again", |picture| count_console(picture) > SOME)?;
        self.note(&format!(
            "mlem try's prompt came {:.1} s after it was started, on tty{number}; \"wrong\" was refused, the next passphrase taken, and tty{} was in front again at its end.",
            prompt.as_secs_f64(),
            back.0
        ));
        // Ended at the prompt, where Backspace alone erases. Not before it is
        // on tty8: the console's text has the same colour as the hint.
        let id = self.start_mlem(&["try", &theme])?;
        self.screen(Duration::from_secs(30), "mlem try's prompt", |picture| count_above(picture, TEXT, 0.85) > SOME)?;
        let (number, _) = self.vt_in_front()?;
        if number < 8 {
            bail!("mlem try's second prompt is on tty{number}");
        }
        self.keys(&["ctrl", "alt", "backspace"])?;
        // mlem try ends a mlemd that is stuck within 20 s.
        let (status, printed) = self.ran(id, Duration::from_secs(40))?;
        fs::write(self.running.dir.join("try.log"), &printed)?;
        if status != 0 {
            bail!("mlem try ended with {status} at Ctrl+Alt+Backspace: {}", printed.trim());
        }
        let back = self.vt_in_front()?;
        if back != before {
            bail!("tty{} was in front after Ctrl+Alt+Backspace, not tty{}", back.0, before.0);
        }
        self.note("Ctrl+Alt+Backspace ended a second mlem try, and tty1 came back.");
        Ok(())
    }

    /// `mlem log` in the VM, once Mlem has left (docs/commands.md, "mlem
    /// log"): the boot read back from the journal, with the passphrase
    /// answered here and who took the display. Kept as `mlem-log.txt`.
    fn mlem_log(&mut self) -> Result<()> {
        let id = self.start_mlem(&["log"])?;
        let (status, printed) = self.ran(id, Duration::from_secs(30))?;
        fs::write(self.running.dir.join("mlem-log.txt"), &printed)?;
        if status != 0 {
            bail!("mlem log ended with {status}: {}", printed.trim());
        }
        let wanted = [
            "Mlem in this boot, which began ",
            "asked for by PID ",
            "answered, ",
            "plymouth: deactivate from PID ",
            "answered here, after ",
        ];
        if let Some(missing) = wanted.iter().find(|text| !printed.contains(*text)) {
            bail!("mlem log does not say {missing:?}:\n{printed}");
        }
        let who = printed.lines().find_map(|line| line.split("plymouth: deactivate from ").nth(1)).unwrap_or("?");
        self.note(&format!("mlem log tells the boot: the request, its answer here, and deactivate from {who}."));
        Ok(())
    }

    /// Runs the run's `mlem` in the VM; returns at once, with the run's number.
    fn start_mlem(&mut self, arguments: &[&str]) -> Result<u32> {
        let id = self.runs;
        self.runs += 1;
        self.agent.send(&format!("mlem {id}\t{}", arguments.join("\t")))?;
        Ok(id)
    }

    /// The VT in front, and its mode.
    fn vt_in_front(&mut self) -> Result<(u32, String)> {
        let from = self.agent.all().len();
        self.agent.send("vt")?;
        let Some((_, _, said)) =
            self.agent.wait_for(from, Duration::from_secs(5), |line| line.strip_prefix("vt ").map(str::to_owned))
        else {
            bail!("the agent did not say which VT is in front");
        };
        let (number, mode) = said.split_once(' ').unwrap_or((&said, ""));
        Ok((number.parse().unwrap_or(0), mode.to_owned()))
    }

    fn plymouth(&mut self, arguments: &[&str]) -> Result<(i32, String)> {
        let id = self.start_plymouth(arguments)?;
        self.ran(id, Duration::from_secs(10))
    }

    /// Fails unless the VT in front is in graphics mode, or text mode.
    fn vt(&mut self, graphics: bool) -> Result<()> {
        // The command has answered; the VT may follow a moment later.
        thread::sleep(Duration::from_millis(200));
        let from = self.agent.all().len();
        self.agent.send("vt")?;
        let Some((_, _, mode)) =
            self.agent.wait_for(from, Duration::from_secs(5), |line| line.strip_prefix("vt ").map(str::to_owned))
        else {
            bail!("the agent did not say which VT is in front");
        };
        let wanted = if graphics { "graphics" } else { "text" };
        if !mode.ends_with(wanted) {
            bail!("the VT in front is {mode}, not in {wanted} mode");
        }
        Ok(())
    }

    /// A unit's ActiveState.
    fn unit_state(&mut self, unit: &str) -> Result<String> {
        let from = self.agent.all().len();
        self.agent.send(&format!("show {unit}"))?;
        self.agent.wait_for(from, Duration::from_secs(10), |line| (line == "shown").then_some(()));
        let all = self.agent.all();
        Ok(all[from..].iter().find_map(|(_, line)| line.strip_prefix("show ActiveState=")).unwrap_or("?").to_owned())
    }

    /// Waits for `unit` to be active, at most `timeout`.
    fn wait_active(&mut self, unit: &str, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            let state = self.unit_state(unit)?;
            if state == "active" {
                return Ok(());
            }
            if Instant::now() > deadline {
                bail!("{unit} is {state}, {} s on", timeout.as_secs());
            }
            thread::sleep(Duration::from_millis(250));
        }
    }

    /// mlem-save.service has put the boot in the state, with its units.
    fn check_saved(&mut self) -> Result<()> {
        // It runs once Mlem has gone.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let saved = self.cat("/var/lib/mlem/state.toml");
            if let Ok(bytes) = saved {
                let state = mlem_core::state::State::read(&String::from_utf8_lossy(&bytes))
                    .map_err(|e| anyhow::anyhow!("/var/lib/mlem/state.toml: {e}"))?;
                let boot = state.boots.first().context("the state has no boot")?;
                self.note(&format!(
                    "mlem save kept the boot: {} ms to the end, {} ms of it waiting, {} units.",
                    boot.end_ms,
                    boot.waiting_ms,
                    boot.units.len()
                ));
                if boot.units.is_empty() || boot.end_ms <= boot.waiting_ms {
                    bail!("the boot that was saved has no units, or no time but the waiting");
                }
                return Ok(());
            }
            // The agent's error for the missing file is not a failure yet.
            self.read = self.agent.all().len();
            if Instant::now() > deadline {
                bail!("mlem-save.service wrote no /var/lib/mlem/state.toml");
            }
            thread::sleep(Duration::from_millis(500));
        }
    }

    /// `systemctl COMMAND` in the VM, then the screen until QEMU stops:
    /// the theme's phase, `what`, in the plain look's dim colour, comes and
    /// stays, and no console text is seen from then on. Returns when the
    /// kernel may have switched the outputs off, on the camera's clock.
    fn shut_down(&mut self, command: &str, what: &str) -> Result<Duration> {
        self.kept_log = Some(self.journal("mlem-log"));
        self.agent.send(&format!("systemctl {command}"))?;
        let (_, asked) =
            self.agent_line(Duration::from_secs(5), |line| line.starts_with("systemctl ").then_some(()))?;
        let shown = self.screen(Duration::from_secs(30), what, |picture| count(picture, DIM) > SOME)?;
        self.snap(command)?;
        let deadline = Instant::now() + Duration::from_secs(60);
        while self.running.child.try_wait()?.is_none() {
            if Instant::now() > deadline {
                bail!("QEMU was still running 60 s after systemctl {command}");
            }
            thread::sleep(Duration::from_millis(50));
        }
        self.stopped = true;
        let ended = self.running.started.elapsed();
        // The kernel switches the outputs off in device_shutdown(), just
        // before it says so: QEMU then shows "Display output is not
        // active." That is the machine stopping, not Mlem leaving.
        let serial = self.serial.all();
        let said = serial
            .iter()
            .find(|(_, line)| line.contains("reboot: Restarting system") || line.contains("reboot: Power down"))
            .map(|(at, _)| *at);
        let off = said.map_or(ended, |at| at.saturating_sub(OUTPUTS_OFF));
        let film = self.camera.as_ref().map(Camera::film).unwrap_or_default();
        let first = film.at(shown).map(|frame| film.picture(frame).clone()).context("no picture of the phase")?;
        let mut last = None;
        for frame in film.frames().iter().filter(|frame| frame.at >= shown && frame.at < off) {
            let picture = film.picture(frame);
            let text = new_console(picture, &first);
            if text > SOME {
                bail!(
                    "console text at {:.0} ms, after {what} ({text} pixels of the console's colours; {})",
                    ms(frame.at),
                    picture.describe()
                );
            }
            last = Some((frame.at, picture.clone()));
        }
        let (last_at, last) = last.context("no picture after the phase")?;
        // The spinner moves to the end: the phase has gone when its text has.
        let gone = film
            .frames()
            .iter()
            .find(|frame| frame.at > last_at && count(film.picture(frame), DIM) <= SOME)
            .map(|frame| frame.at);
        let mut said_what = what.to_owned();
        if let Some(first) = said_what.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        self.note(&format!(
            "{said_what} was on screen {:.0} ms after systemctl {command}, and stayed {:.1} s, until {}.",
            ms(shown.saturating_sub(asked)),
            gone.unwrap_or(ended).saturating_sub(shown).as_secs_f64(),
            match (gone, said) {
                (Some(gone), Some(said)) => format!(
                    "the kernel switched the outputs off, {:.0} ms before it said so",
                    ms(said.saturating_sub(gone))
                ),
                (None, _) => "QEMU stopped".to_owned(),
                (Some(_), None) => "the screen changed, and the kernel said nothing of the end".to_owned(),
            }
        ));
        if count(&last, DIM) <= SOME {
            bail!("the last picture, at {:.0} ms, no longer shows {what}: {}", ms(last_at), last.describe());
        }
        last.save(&self.running.dir.join("last.png"))?;
        Ok(off)
    }

    /// Fails unless mlemd has left, and cleanly.
    fn left(&mut self) -> Result<()> {
        thread::sleep(Duration::from_millis(500));
        let (state, result) = self.mlem_state()?;
        if state != "inactive" || result != "success" {
            bail!("mlem.service is {state}, with the result {result}: mlemd did not leave cleanly");
        }
        Ok(())
    }

    /// mlem.service's ActiveState and Result.
    fn mlem_state(&mut self) -> Result<(String, String)> {
        let from = self.agent.all().len();
        self.agent.send("show-mlem")?;
        self.agent.wait_for(from, Duration::from_secs(10), |line| (line == "shown").then_some(()));
        let all = self.agent.all();
        let shown = |key: &str| {
            all[from..]
                .iter()
                .find_map(|(_, line)| line.strip_prefix("show ")?.strip_prefix(key)?.strip_prefix('='))
                .unwrap_or("?")
                .to_owned()
        };
        Ok((shown("ActiveState"), shown("Result")))
    }

    /// Whether any keyboard has its Caps Lock light on.
    fn caps_lock_lit(&mut self) -> Result<bool> {
        // The lights are set when the key is handled.
        thread::sleep(Duration::from_millis(300));
        let from = self.agent.all().len();
        self.agent.send("leds")?;
        thread::sleep(Duration::from_millis(500));
        let lines = self.agent.all();
        let lit = lines[from.min(lines.len())..]
            .iter()
            .any(|(_, line)| line.starts_with("leds ") && line.contains("caps_lock=1"));
        self.read = lines.len();
        Ok(lit)
    }
}

fn from_hex(hex: &str) -> Vec<u8> {
    (0..hex.len()).step_by(2).filter_map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok()).collect()
}

fn ms(at: Duration) -> f64 {
    at.as_secs_f64() * 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 300 by 400, black, with white where `white` says.
    fn picture(white: impl Fn(usize, usize) -> bool) -> Picture {
        let (width, height) = (300, 400);
        let mut rgb = vec![0; width * height * 3];
        for (index, pixel) in rgb.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            if white(index % width, index / width) {
                *pixel = [255, 255, 255];
            }
        }
        Picture { width: width as u32, height: height as u32, rgb }
    }

    #[test]
    fn a_moved_logo_is_not_text_and_white_text_is() {
        let logo = |top: usize| move |x: usize, y: usize| (100..160).contains(&x) && (top..top + 30).contains(&y);
        let handed = picture(logo(250));
        let risen = picture(logo(178));
        // The console: the logo gone, a line of white text at the top.
        let console = picture(|x, y| (4..12).contains(&y) && x % 3 == 0);
        assert_eq!(new_console_unmoved(&risen, &handed), 0);
        assert!(new_console_unmoved(&console, &handed) > SOME);
        assert!(new_console(&risen, &handed) > SOME, "the strict count sees the move");
        assert_eq!(new_console(&console, &handed), 800);
    }
}
