//! `cargo xtask test`: the scenarios of docs/development/testing.md that M1
//! can pass, each a boot of the test VM.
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
use crate::vm::{Running, Screen, Vm};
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
    /// A request that expires leaves the screen.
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
        Scenario::Layout => {
            vconsole = Some("XKBLAYOUT=fr,us\nXKBVARIANT=latin9,\nXKBOPTIONS=grp:alt_shift_toggle\n".to_owned());
        }
        _ => {}
    }
    let filmed = gpu != Gpu::None && gpu != Gpu::VirtioVgaGl;
    let vm = Vm {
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
    let mut boot = Boot { running, camera, agent, serial, read: 0, notes: String::new() };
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
        self.type_text(&format!("{passphrase}\n"))?;
        let (_, at) = self.agent_line(Duration::from_secs(60), |line| (line == "real-root").then_some(()))?;
        self.note(&format!("The real root at {:.1} s.", at.as_secs_f64()));
        Ok(())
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
