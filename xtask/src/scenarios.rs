//! `cargo xtask test`: the scenarios of docs/development/testing.md that M1
//! and M2 can pass, each a boot of the test VM.
//!
//! Each boot has the camera on the screen, the agent of
//! `tests/vm/scenarios` in the VM, and QMP's keyboard. The screen is read
//! by colour: the plain look uses none of the console's palette, so a
//! pixel of that palette is console text (mlem-core's `plain`). What each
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
use mlem_core::plain::{CONSOLE, ERROR, Rgb, TEXT, WARNING};
use mlem_vm_camera::{Camera, Film, Picture};

use crate::lines::Lines;
use crate::vm::{Running, Screen, Splash, Vm};
use crate::{Gpu, TestArgs, setup, target_dir};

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
    /// 20 ms, no console text comes before the login screen, and Mlem leaves
    /// when Mrrp says `quit`. Without the handoff's finer points, which are
    /// M3's.
    ToMrrp,
}

impl Scenario {
    fn name(self) -> String {
        self.to_possible_value().map(|value| value.get_name().to_owned()).unwrap_or_default()
    }
}

/// The plain look draws its text with at least this many pixels.
const SOME: usize = 40;

pub fn run(args: &TestArgs) -> Result<()> {
    let scenarios =
        if args.scenarios.is_empty() { Scenario::value_variants().to_vec() } else { args.scenarios.clone() };
    let dir = target_dir().join("vm/test");
    fs::create_dir_all(&dir)?;
    let mut report = String::new();
    let mut failed = Vec::new();
    for &scenario in &scenarios {
        let name = scenario.name();
        eprintln!("xtask: test {name}");
        let folder = dir.join(&name);
        let started = Instant::now();
        let (passed, notes) = match try_scenario(scenario, args.gpu, &folder) {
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
        bail!("{} of {} scenarios failed: {}", failed.len(), scenarios.len(), failed.join(", "));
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
}

fn try_scenario(scenario: Scenario, gpu: Gpu, dir: &Path) -> Result<String> {
    let name = scenario.name();
    let gpu = if scenario == Scenario::NoGpu { Gpu::None } else { gpu };
    let mut arguments = vec![format!("mlem.vm.scenario={name}"), "mlem.debug=1".to_owned()];
    let mut vconsole = None;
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
        _ => {}
    }
    let filmed = gpu != Gpu::None && gpu != Gpu::VirtioVgaGl;
    let vm = Vm {
        splash: Splash::Mlem,
        screen: Screen::Hidden,
        terminal: false,
        catnip: true,
        gpu,
        arguments,
        probe: true,
        snapshot: true,
        paused: filmed,
        vconsole,
    };
    let mut running = vm.prepare(dir, false)?.start()?;
    let camera = if filmed { Some(Camera::start(running.qmp.clone(), running.started, dir)?) } else { None };
    if filmed {
        running.go()?;
    }
    let agent = running.probe.clone().context("the VM has no port for the agent")?;
    let serial = running.serial.clone().context("the VM's serial port is not on a socket")?;
    let mut boot = Boot { running, camera, agent, serial, read: 0, notes: String::new(), runs: 0 };
    let result = script(scenario, &mut boot);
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
    // mlemd's journal, kept on every run.
    let log = boot.journal("mlem-log");
    fs::write(dir.join("mlem.log"), &log)?;
    if result.is_err() {
        // The whole journal is in the real root: get there through the
        // serial console, where systemd's console agent asks too. Its
        // prompt ends with no newline, so it cannot be waited for.
        if !boot.in_real_root() {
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

fn script(scenario: Scenario, boot: &mut Boot) -> Result<()> {
    // Catnip hands over in a few seconds, and the request comes a few after.
    let (_, asked_at) = boot.agent_line(Duration::from_secs(60), |line| line.starts_with("asked ").then_some(()))?;
    let handed = boot.handed_over();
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
    let prompt = boot.screen(Duration::from_secs(10), "Mlem's prompt", |picture| count(picture, TEXT) > SOME)?;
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

    match scenario {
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
                boot.screen(limit + Duration::from_secs(10), "console text", |picture| count_console(picture) > SOME)?;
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
        Scenario::SwitchRoot => {
            boot.unlock(setup::PASSPHRASE)?;
            thread::sleep(Duration::from_secs(1));
            boot.agent.send("find-mlemd")?;
            let (pid, _) =
                boot.agent_line(Duration::from_secs(5), |line| line.strip_prefix("mlemd ").map(str::to_owned))?;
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
            let (state, main_pid) = (shown("ActiveState"), shown("MainPID"));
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
        }
        Scenario::PlymouthCommand => text_from = Some(plymouth_command(boot)?),
        Scenario::Emergency => {
            boot.type_text(&format!("{}\n", setup::PASSPHRASE))?;
            let (_, gone) = boot.agent_line(Duration::from_secs(30), |line| line.starts_with("gone ").then_some(()))?;
            text_from = Some(gone);
            let readable =
                boot.screen(Duration::from_secs(60), "the emergency shell", |picture| count_console(picture) > SOME)?;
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
            let readable = boot.screen(Duration::from_secs(90), "a getty", |picture| count_console(picture) > SOME)?;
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
                boot.screen(Duration::from_secs(20), "a login prompt", |picture| count_console(picture) > SOME)?;
            boot.snap("getty")?;
            boot.note(&format!(
                "The login prompt could be read {:.0} ms after plymouth-quit.service was let go.",
                ms(readable.saturating_sub(released))
            ));
            boot.left()?;
        }
        Scenario::ToMrrp => {
            if !Path::new(MRRP_UNIT).exists() {
                bail!("Mrrp is not installed on this computer ({MRRP_UNIT})");
            }
            boot.unlock(setup::PASSPHRASE)?;
            // Mlem's look is black once the prompt has gone; Mrrp's is not.
            let greeter = boot.screen(Duration::from_secs(60), "Mrrp's login screen", |picture| {
                not_black(picture) > picture.rgb.len() / 3 / 5
            })?;
            text_from = Some(greeter);
            thread::sleep(Duration::from_millis(500));
            boot.snap("mrrp")?;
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
        }
        Scenario::NoGpu => unreachable!(),
    }
    // A moment for whatever comes next to reach the screen.
    thread::sleep(Duration::from_secs(2));
    let film = boot.camera.as_ref().map(Camera::film).unwrap_or_default();
    match handed {
        Some(handed) => check_no_text(&film, handed, text_from, &mut boot.notes)?,
        None => boot.note("Catnip's hand-over is not in the serial log: the screen was not checked for text."),
    }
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
fn deactivate_answered(log: &str) -> Option<Duration> {
    let at = |line: &str| -> Option<f64> { line.strip_prefix('[')?.split(']').next()?.trim().parse().ok() };
    let (asked, connection) = log.lines().find_map(|line| {
        let connection = line.split("event Plymouth { connection: ").nth(1)?.strip_suffix(", request: Deactivate }")?;
        Some((at(line)?, connection.to_owned()))
    })?;
    let reply = format!("action Reply {{ connection: {connection}, reply: Ack }}");
    let answered = log.lines().find(|line| line.ends_with(&reply)).and_then(at)?;
    Some(Duration::from_secs_f64((answered - asked).max(0.0)))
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
        let text = count_console(picture);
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
    let colour = [colour.0, colour.1, colour.2];
    picture.rgb.as_chunks::<3>().0.iter().filter(|pixel| **pixel == colour).count()
}

fn not_black(picture: &Picture) -> usize {
    picture.rgb.as_chunks::<3>().0.iter().filter(|pixel| **pixel != [0, 0, 0]).count()
}

/// Pixels of the console's palette, black left out.
fn count_console(picture: &Picture) -> usize {
    let palette: Vec<[u8; 3]> = CONSOLE.iter().map(|colour| [colour.0, colour.1, colour.2]).collect();
    picture.rgb.as_chunks::<3>().0.iter().filter(|pixel| palette.contains(pixel)).count()
}

impl Boot {
    fn note(&mut self, text: &str) {
        let _ = writeln!(self.notes, "- {text}");
    }

    fn in_real_root(&self) -> bool {
        self.agent.all().iter().any(|(_, line)| line == "real-root")
    }

    /// The boot's journal so far (`journal`), or mlem.service's (`mlem-log`),
    /// as the agent sends it.
    fn journal(&self, command: &str) -> String {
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

    /// When Catnip handed over to the kernel, on the camera's clock.
    fn handed_over(&self) -> Option<Duration> {
        self.serial.all().iter().find(|(_, line)| line.contains("handing over at")).map(|(at, _)| *at)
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
            None => bail!("plymouth did not end within {} s", timeout.as_secs()),
        }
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

fn ms(at: Duration) -> f64 {
    at.as_secs_f64() * 1000.0
}
