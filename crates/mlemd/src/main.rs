//! Mlem's daemon (docs/design/architecture.md): it holds the display, the
//! keyboard and the passphrase, and answers on Plymouth's socket. It draws
//! the plain look over the bridge frame (docs/design/handoff.md).
//!
//! From M4 on, a theme draws, in the renderer ([`renderer`]), and the plain
//! look stands in for it when it cannot (docs/design/rendering.md).
//!
//! `mlemd` runs the loop of docs/design/input.md, "Input and the event
//! loop": it turns what happens into the state machine's events, and does
//! what its actions say, in [`Daemon::act`] and nowhere else.
//!
//! `mlemd restore-console` is the unit's `ExecStopPost=`: after a crash or
//! a kill, it gives the console back (docs/design/robustness.md).
//!
//! `mlemd --phase=reboot` (or `poweroff`, `halt`, `kexec`) is
//! `mlem-shutdown@.service`'s: the splash on the way down, until the
//! kernel stops the machine (docs/design/handoff.md, "On the way down").
//! If a `mlemd` is still there, as during an offline update, that one is
//! told instead.
//!
//! `mlemd --try FOLDER` is `mlem try`'s: the same, on a VT that nobody
//! uses, with the bundle and the requests of FOLDER ([`try_out`]).
//!
//! Called `plymouth`, it is Plymouth's command, for the initramfs
//! ([`plymouth::command`]).

#![forbid(unsafe_code)]

mod agent;
mod bridge;
mod kept;
mod keyboards;
mod keys;
mod log;
mod outputs;
mod plain;
mod plymouth;
mod record;
mod renderer;

use std::collections::{BTreeSet, VecDeque};
use std::ffi::c_int;
use std::fs::File;
use std::io::{self, Read};
use std::process::ExitCode;
use std::time::Duration;

use mlem_core::bundle::{self, Index};
use mlem_core::config::Config;
use mlem_core::handoff::record::Output as RecordedOutput;
use mlem_core::plymouth::{Mode, SOCKET, TRY_SOCKET};
use mlem_core::progress::Estimate;
use mlem_core::renderer::Phase;
use mlem_core::secret::Passphrase;
use mlem_core::state::{Seen, State};
use mlem_core::uevent::{Change, Device, Uevent};
use mlem_core::{Action, Edit, Event, Locks, OutputId, SecretEdit, Splash, Time, View};
use mlem_sys::dir::Access;
use mlem_sys::input::KeyState;
use mlem_sys::notify::Notifier;
use mlem_sys::poller::Poller;
use mlem_sys::process::Process;
use mlem_sys::signals::{self, Signals};
use mlem_sys::uevent::Uevents;
use mlem_sys::vt::{Display, Vt};
use mlem_sys::{Dir, clock, kms, memory};

use crate::agent::Agent;
use crate::bridge::Handoff;
use crate::keyboards::Keyboards;
use crate::keys::{Keymap, Keys, Press};
use crate::log::{debug, error, info, warning};
use crate::outputs::{Added, Outputs};
use crate::plain::Plain;
use crate::renderer::{Heard, NewOutput, Renderer};

/// Where `mlem bundle` puts it in the initramfs (docs/development/packaging.md).
const BUNDLE: &str = "/usr/lib/mlem/bundle";
const BUNDLE_LIMIT: u64 = 64 << 20;
/// In `mlem try`'s folder: its bundle, and its requests.
const TRY_BUNDLE: &str = "bundle";
const TRY_ASK: &str = "ask-password";
/// A card whose driver is still registering it is tried again this often,
/// for this long.
const UNREADY_EVERY: Duration = Duration::from_millis(10);
const UNREADY_FOR: Duration = Duration::from_secs(2);
/// How long `deactivate` waits for a frame on its way to the screen.
const FINISH_FLIPS: Duration = Duration::from_millis(50);

/// What woke the loop.
const SIGNALS: u64 = 1;
const UEVENTS: u64 = 2;
const AGENT: u64 = 3;
const PLYMOUTH: u64 = 4;
const KMSG: u64 = 7;
/// Cards and keyboards are numbered from here.
const DEVICES: u64 = 16;

/// Kept by systemd-tmpfiles, systemd and the kernel in the initramfs, and
/// not in the real root (systemd's initrd interface).
const INITRD_RELEASE: &str = "1/root/etc/initrd-release";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let name = args.first().map(|name| name.rsplit('/').next().unwrap_or(name)).unwrap_or_default();
    if name == "plymouth" {
        return plymouth::command(&args[1..]);
    }
    match args.get(1).map(String::as_str) {
        None => daemon(Phase::Boot, None),
        Some("restore-console") => restore_console(),
        Some("--try") if args.len() == 3 => try_out(&args[2]),
        Some(other) => match other.strip_prefix("--phase=").and_then(shutdown_phase) {
            Some((phase, mode)) => shutdown(phase, &mode),
            None => {
                error!(
                    "there is no command {other:?}: mlemd takes none, restore-console, or --phase=reboot, poweroff, halt or kexec"
                );
                ExitCode::from(2)
            }
        },
    }
}

/// The phase and Plymouth's mode for `--phase=`, named as systemd's
/// targets are.
fn shutdown_phase(name: &str) -> Option<(Phase, Mode)> {
    match name {
        "reboot" | "kexec" => Some((Phase::Reboot, Mode::Reboot)),
        "poweroff" | "halt" => Some((Phase::Shutdown, Mode::Shutdown)),
        _ => None,
    }
}

/// At reboot or power-off: the `mlemd` that is still there, if any, is
/// told; else this one shows the splash.
fn shutdown(phase: Phase, mode: &Mode) -> ExitCode {
    match plymouth::forward(mode) {
        Ok(true) => {
            info!("another mlemd shows the splash: it is told {}", mode.name());
            if let Err(e) = Notifier::from_environment().and_then(|notifier| notifier.ready()) {
                warning!("cannot tell systemd: {e}");
            }
            return ExitCode::SUCCESS;
        }
        Ok(false) => {}
        Err(e) => warning!("Plymouth's socket: {e}"),
    }
    daemon(phase, None)
}

fn daemon(phase: Phase, trying: Option<&Try>) -> ExitCode {
    match Daemon::start(phase, trying) {
        Ok(Some(mut daemon)) => {
            let result = daemon.run();
            if let Err(e) = &result {
                error!("{e}");
                // As SIGTERM would: wipe, let go, give the console back.
                daemon.feed(Event::Terminate);
            }
            if result.is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(e) => {
            error!("cannot start: {e}");
            ExitCode::FAILURE
        }
    }
}

/// What `mlemd --try` has instead of the system's: `mlem try`'s folder,
/// with its bundle and its `ask-password`, and the VT it switched to.
struct Try {
    folder: Dir,
    vt: u32,
}

/// The VTs below this one are those that logind starts gettys on, and that
/// display managers and desktops use.
const TRY_FROM: u32 = 8;

/// `mlemd --try FOLDER`: the first VT from [`TRY_FROM`] on that nobody
/// uses, a boot there that `mlem try` plays, and the VT that was in front
/// in front again. Nothing stays: no handoff record, no state, no copy of
/// the bundle, and Ctrl+Alt+Backspace, Ctrl+Alt+Delete or a switch to
/// another VT end it (docs/design/themes.md, "Previewing").
fn try_out(folder: &str) -> ExitCode {
    let switched = Dir::open("/dev").and_then(|dev| {
        let (free, before) = Vt::free(&dev, TRY_FROM)?;
        let vt = Vt::open(&dev, free)?;
        vt.activate(free)?;
        vt.wait_active()?;
        Ok((vt, before))
    });
    let (vt, before) = match switched {
        Ok(switched) => switched,
        Err(e) => {
            error!("no VT to try on: {e}");
            return ExitCode::FAILURE;
        }
    };
    info!("trying on tty{}, from tty{before}", vt.number());
    let status = match Dir::open(folder) {
        Ok(folder) => daemon(Phase::Boot, Some(&Try { folder, vt: vt.number() })),
        Err(e) => {
            error!("the folder of mlem try: {e}");
            ExitCode::FAILURE
        }
    };
    if let Err(e) = vt.activate(before) {
        error!("cannot switch back to tty{before}: {e}; Ctrl+Alt+F{before} does");
    }
    status
}

/// After a crash, a kill or the watchdog, the VT goes back to text mode and
/// to the kernel's switching, so that the console agent's question can be
/// read and answered. After a clean end it does nothing: the VT may belong
/// to the display manager by then (docs/design/robustness.md).
fn restore_console() -> ExitCode {
    let result = std::env::var("SERVICE_RESULT").unwrap_or_default();
    if result == "success" {
        return ExitCode::SUCCESS;
    }
    let status = std::env::var("EXIT_STATUS").unwrap_or_default();
    let restored = Dir::open("/dev").and_then(|dev| {
        let vt = Vt::in_front(&dev, &Dir::open("/sys")?)?;
        vt.give_back()?;
        Ok(vt.number())
    });
    match restored {
        Ok(number) => {
            info!("mlemd ended with {result:?} ({status}): tty{number} shows the console again");
            ExitCode::SUCCESS
        }
        Err(e) => {
            error!("mlemd ended with {result:?} ({status}), and the console cannot be given back: {e}");
            ExitCode::FAILURE
        }
    }
}

struct Daemon {
    dev: Dir,
    proc: Dir,
    run: Dir,
    poller: Poller,
    signals: Signals,
    vt_signals: (c_int, c_int),
    uevents: Uevents,
    agent: Agent,
    plymouth: plymouth::Socket,
    notifier: Notifier,
    /// When to tell the watchdog next, and how often.
    watchdog: Option<(Duration, Duration)>,
    vt: Option<Vt>,
    outputs: Outputs,
    keyboards: Keyboards,
    keys: Keys,
    plain: Plain,
    /// What was on screen before Mlem: the bridge frame under everything.
    handoff: Handoff,
    /// What each output shows, for the handoff record.
    views: Vec<(OutputId, View)>,
    /// The theme, if there is one.
    renderer: Option<Renderer>,
    /// The kernel's log, for the details view: only with a theme.
    kmsg: Option<File>,
    /// The bundle, for its copy at the end of the boot.
    bundle: Option<File>,
    /// The outputs that show the renderer's frames.
    themed: BTreeSet<OutputId>,
    /// `[handoff] record`.
    record: bool,
    /// A record is in `/run/mlem`.
    recorded: bool,
    splash: Splash,
    /// What was typed: locked in memory, wiped as the state machine says.
    secret: Box<Passphrase>,
    /// The character of the `Insert` being handled.
    typing: Option<char>,
    queue: VecDeque<Event>,
    /// [`Self::feed`] is at work: events from actions wait in the queue.
    draining: bool,
    locks: Locks,
    holding: bool,
    /// The keyboards are let go of once the actions of the event are done:
    /// after `deactivate`'s answer (Self::deactivate).
    ungrab_after: bool,
    real_root: bool,
    /// Cards that were not ready when their uevent came: when to try each
    /// again, and until when.
    unready: Vec<(String, Duration, Duration)>,
    /// When `mlemd` started, on the monotonic clock.
    started: Duration,
    /// The processes that asked, watched until they end: their PID and token.
    askers: Vec<(u32, u64, Process)>,
    next_token: u64,
    exit: bool,
    /// `mlemd --try`: nothing of it stays, and it ends at a word.
    trying: bool,
}

impl Daemon {
    /// None if there is nothing to do: the splash at shutdown is off.
    fn start(phase: Phase, trying: Option<&Try>) -> io::Result<Option<Self>> {
        let started = clock::monotonic();
        // Never in a core dump (docs/design/unlocking.md, "The secret").
        memory::not_dumpable()?;
        // Opened once, here: after the switch to the real root these are the
        // same mounts, and no path from Mlem's old root leads to them.
        let dev = Dir::open("/dev")?;
        let sys = Dir::open("/sys")?;
        let run = Dir::open("/run")?;
        let proc = Dir::open("/proc")?;
        let command_line = String::from_utf8_lossy(&proc.read("cmdline", 64 * 1024)?).into_owned();
        log::set_debug(command_line.split_whitespace().any(|word| word == "mlem.debug=1"));

        let notifier = Notifier::from_environment()?;
        let vt_signals = signals::for_vt();
        let signals = Signals::block(&[signals::TERMINATE, signals::INTERRUPT, vt_signals.0, vt_signals.1])?;
        let mut secret = Passphrase::new();
        if let Err(e) = memory::lock(secret.memory()) {
            warning!("cannot lock the passphrase's buffer in memory: {e}");
        }
        let (keymap, config, pictures, bundle_file, state) = read_bundle(&run, trying.map(|t| &t.folder));
        if phase != Phase::Boot && !config.shutdown.enable {
            info!("[shutdown] enable is false: no splash on the way down");
            notifier.ready()?;
            return Ok(None);
        }
        let mut keys = Keys::new(keymap);
        if trying.is_some() {
            keys.end_with_ctrl_alt_backspace();
        }
        let handoff = Handoff::read(&sys, pictures, &config);
        let mut outputs = Outputs::default();
        // Until an output says what is lit, a dark one takes Catnip's mode.
        if let Some(mode) = handoff.catnip_mode() {
            outputs.keep_size(mode);
        }
        // One left by an earlier mlemd of this boot is about nothing now.
        if trying.is_none()
            && let Err(e) = record::remove(&run)
        {
            warning!("handoff record: {e}");
        }
        let uevents = Uevents::open()?;
        let agent = match trying {
            Some(trying) => Agent::in_folder(&trying.folder, TRY_ASK)?,
            None => Agent::new(&run)?,
        };
        // Before systemd hears that Mlem is ready: units ordered after it
        // find the socket.
        let plymouth = plymouth::Socket::listen(if trying.is_some() { TRY_SOCKET } else { SOCKET });
        let vt = match trying.map_or_else(|| Vt::in_front(&dev, &sys), |trying| Vt::open(&dev, trying.vt)) {
            Ok(vt) => Some(vt),
            Err(e) => {
                warning!("no VT: {e}");
                None
            }
        };
        let bundle = bundle_file.as_ref().and_then(|file| file.try_clone().ok());
        let renderer = Renderer::new(&config, &command_line, bundle_file, &dev, phase);
        // The theme's earlier boots (docs/design/themes.md, "Progress").
        let theme = renderer.as_ref().map_or(mlem_core::config::theme::PLAIN, Renderer::theme).to_owned();
        let state = state.and_then(|text| match State::read(&text) {
            Ok(state) => Some(state),
            Err(e) => {
                warning!("bundle: state.toml is not used: {e}");
                None
            }
        });
        let estimate = state.and_then(|state| Estimate::new(&state.boots, &theme));
        info!("progress {}", if estimate.is_some() { "is known from earlier boots" } else { "is not known" });
        let mut splash = if renderer.is_some() { Splash::with_theme() } else { Splash::new() };
        splash = splash.with_progress(&theme, estimate).in_phase(phase);
        if config.splash.details || command_line.split_whitespace().any(|word| word == "mlem.details=1") {
            splash = splash.showing_details();
        }
        let kmsg = renderer.as_ref().and_then(|_| match dev.file("kmsg", Access::Read) {
            Ok(file) => Some(file),
            Err(e) => {
                warning!("the details view has no kernel log: {e}");
                None
            }
        });
        let poller = Poller::new()?;
        poller.add(&signals, SIGNALS)?;
        poller.add(&uevents, UEVENTS)?;
        poller.add(&agent.watch, AGENT)?;
        if let Some(listener) = &plymouth.listener {
            poller.add(listener, PLYMOUTH)?;
        }
        if let Some(kmsg) = &kmsg {
            poller.add(kmsg, KMSG)?;
        }
        let now = clock::monotonic();
        let watchdog = notifier.watchdog_every().map(|every| (now + every, every));
        Ok(Some(Self {
            dev,
            proc,
            run,
            poller,
            signals,
            vt_signals,
            uevents,
            agent,
            plymouth,
            notifier,
            watchdog,
            vt,
            outputs,
            keyboards: Keyboards::default(),
            keys,
            plain: Plain::with(&config),
            handoff,
            views: Vec::new(),
            splash,
            renderer,
            kmsg,
            bundle,
            themed: BTreeSet::new(),
            record: config.handoff.record && trying.is_none(),
            recorded: false,
            secret,
            typing: None,
            queue: VecDeque::new(),
            draining: false,
            locks: Locks::default(),
            holding: false,
            ungrab_after: false,
            real_root: trying.is_some(),
            unready: Vec::new(),
            started,
            askers: Vec::new(),
            next_token: DEVICES,
            exit: false,
            trying: trying.is_some(),
        }))
    }

    fn run(&mut self) -> io::Result<()> {
        info!("started on tty{}", self.vt.as_ref().map_or(0, Vt::number));
        // What is there already; uevents bring the rest.
        self.scan_devices();
        self.read_kmsg();
        let requests = self.agent.scan();
        for event in requests {
            self.request(event);
        }
        self.feed(Event::Started);

        while !self.exit {
            let now = clock::monotonic();
            let deadline = [
                self.splash.next_deadline().map(|time| time.0),
                self.keys.next_repeat(),
                self.outputs.next_deadline(),
                self.watchdog.map(|(next, _)| next),
                self.unready.iter().map(|(_, next, _)| *next).min(),
                self.renderer.as_ref().and_then(Renderer::next_deadline),
            ]
            .into_iter()
            .flatten()
            .min();
            for token in self.poller.wait(deadline.map(|deadline| deadline.saturating_sub(now)))? {
                self.woken(token)?;
            }

            let now = clock::monotonic();
            if let Some((next, every)) = self.watchdog
                && next <= now
            {
                let _ = self.notifier.alive();
                self.watchdog = Some((now + every, every));
            }
            for id in self.outputs.overdue(now) {
                self.feed(Event::Flipped(id));
            }
            if let Some(renderer) = &mut self.renderer {
                let heard = renderer.check(now, &self.poller);
                self.heard(heard);
            }
            let due: Vec<String> =
                self.unready.iter().filter(|(_, next, _)| *next <= now).map(|(name, _, _)| name.clone()).collect();
            for name in due {
                self.device(Change::Added, Device::Card(name));
            }
            if let Some(press) = self.keys.repeated(now) {
                self.pressed(press);
            }
            if self.splash.next_deadline().is_some_and(|deadline| deadline.0 <= now) {
                self.feed(Event::Tick);
            }
        }
        info!("done");
        Ok(())
    }

    fn woken(&mut self, token: u64) -> io::Result<()> {
        match token {
            SIGNALS => {
                for signal in self.signals.arrived()? {
                    let event = match signal {
                        signals::TERMINATE | signals::INTERRUPT => Event::Terminate,
                        signal if signal == self.vt_signals.0 => Event::VtRelease,
                        signal if signal == self.vt_signals.1 => Event::VtAcquire,
                        _ => continue,
                    };
                    self.feed(event);
                }
            }
            UEVENTS => {
                for message in self.uevents.messages()? {
                    match mlem_core::uevent::parse(&message) {
                        Some(Uevent::Device(change, device)) => self.device(change, device),
                        Some(Uevent::Lost) => {
                            warning!("uevents were lost: looking at the devices again");
                            self.scan_devices();
                        }
                        None => {}
                    }
                }
            }
            AGENT => {
                for event in self.agent.changes() {
                    self.request(event);
                }
            }
            PLYMOUTH => self.plymouth.accept(&self.poller, &mut self.next_token, &self.proc),
            KMSG => self.read_kmsg(),
            renderer::SOCKET | renderer::PROCESS => {
                let Some(renderer) = &mut self.renderer else { return Ok(()) };
                let heard =
                    if token == renderer::SOCKET { renderer.read(&self.poller) } else { renderer.ended(&self.poller) };
                self.heard(heard);
            }
            token if self.plymouth.owns(token) => {
                for event in self.plymouth.read(&self.poller, token) {
                    self.feed(event);
                }
            }
            token => {
                if let Some(index) = self.askers.iter().position(|(_, asker, _)| *asker == token) {
                    let (pid, _, process) = self.askers.remove(index);
                    let _ = self.poller.remove(&process);
                    self.feed(Event::Exited { pid });
                } else if self.outputs.card(token).is_some() {
                    for id in self.outputs.flips(token) {
                        self.feed(Event::Flipped(id));
                    }
                } else if self.keyboards.by_token(token).is_some() {
                    self.keyboard(token);
                }
            }
        }
        Ok(())
    }

    /// The kernel's messages since the last read, for the details view: at
    /// the start, the whole boot's, of which the view keeps the last lines.
    fn read_kmsg(&mut self) {
        let Some(kmsg) = &mut self.kmsg else { return };
        let mut lines = VecDeque::new();
        let mut buffer = [0; 8192];
        loop {
            match kmsg.read(&mut buffer) {
                Ok(0) => break,
                Ok(length) => {
                    if let Some(record) = mlem_core::kmsg::parse(&buffer[..length]).filter(|record| record.is_shown()) {
                        if lines.len() == mlem_core::splash::LOG_LINES {
                            lines.pop_front();
                        }
                        lines.push_back(record.line());
                    }
                }
                // Overwritten before it was read: the next one comes.
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => {
                    warning!("the kernel's log: {e}");
                    if let Some(kmsg) = self.kmsg.take() {
                        let _ = self.poller.remove(&kmsg);
                    }
                    break;
                }
            }
        }
        if !lines.is_empty() {
            self.feed(Event::Logged(lines.into()));
        }
    }

    /// What the renderer said, for the state machine.
    fn heard(&mut self, heard: Vec<Heard>) {
        for heard in heard {
            let event = match heard {
                Heard::Ready => Event::RendererReady,
                Heard::Drew { output, entering } => Event::RendererDrew { output, entering },
                Heard::Gone => {
                    self.themed.clear();
                    Event::RendererGone
                }
            };
            self.feed(event);
        }
    }

    /// The outputs as the renderer gets them, with the bridge frame on each.
    fn renderer_outputs(&self) -> Vec<NewOutput> {
        let bridge = self.handoff.bridge();
        self.outputs
            .all()
            .into_iter()
            .map(|(id, size, simple)| {
                let picture = self.handoff.on(size).1.map(|(picture, (x, y))| mlem_core::renderer::Rect {
                    x,
                    y,
                    width: picture.width,
                    height: picture.height,
                });
                let colour = bridge.colour;
                let bridge = mlem_core::renderer::BridgeView { colour: [colour.0, colour.1, colour.2], picture };
                NewOutput { id, size, simple, bridge }
            })
            .collect()
    }

    /// Tells the renderer that outputs came or went.
    fn outputs_changed(&mut self) {
        let outputs = self.renderer_outputs();
        let Some(renderer) = &mut self.renderer else { return };
        let (plain, handoff) = (&self.plain, &self.handoff);
        renderer
            .outputs(outputs, &|output, canvas| plain.paint(canvas, &View::default(), None, handoff.on(output.size)));
    }

    /// Every card and keyboard under `/dev` that is not known yet.
    fn scan_devices(&mut self) {
        for (folder, prefix) in [("dri", "card"), ("input", "event")] {
            let names = self.dev.dir(folder).and_then(|dir| dir.names()).unwrap_or_default();
            for name in names.iter().filter(|name| mlem_core::uevent::is_numbered(name, prefix)) {
                let device = format!("{folder}/{name}");
                let device = if folder == "dri" { Device::Card(device) } else { Device::Input(device) };
                self.device(Change::Added, device);
            }
        }
    }

    /// An event of the agent's. The process that asks is watched, so that
    /// the prompt knows when it has finished checking the answer
    /// (mlem_core's `CHECKING_AT_MOST`).
    fn request(&mut self, event: Event) {
        if let Event::Asked(request) = &event
            && let Some(pid) = request.pid
            && !self.askers.iter().any(|(asker, _, _)| *asker == pid)
        {
            let token = self.next_token;
            match Process::open(pid).and_then(|process| self.poller.add(&process, token).map(|()| process)) {
                Ok(process) => {
                    self.next_token += 1;
                    self.askers.push((pid, token, process));
                }
                Err(e) => debug!("process {pid} cannot be watched: {e}"),
            }
        }
        self.feed(event);
    }

    /// A card that could not be opened: tried again every 10 ms for 2 s
    /// if the driver was still registering it, or left.
    fn not_added(&mut self, name: String, error: &io::Error) {
        let now = clock::monotonic();
        if !kms::not_ready(error) {
            self.unready.retain(|(unready, _, _)| *unready != name);
            warning!("card {name}: {error}");
            return;
        }
        match self.unready.iter_mut().find(|(unready, _, _)| *unready == name) {
            Some((_, _, until)) if *until <= now => {
                self.unready.retain(|(unready, _, _)| *unready != name);
                warning!("card {name}: {error}, still after {} s", UNREADY_FOR.as_secs());
            }
            Some((_, next, _)) => *next = now + UNREADY_EVERY,
            None => {
                debug!("card {name} is not ready yet");
                self.unready.push((name, now + UNREADY_EVERY, now + UNREADY_FOR));
            }
        }
    }

    fn device(&mut self, change: Change, device: Device) {
        match (change, device) {
            (Change::Added, Device::Card(name)) => {
                let token = self.next_token;
                match self.outputs.add_card(&self.dev, &name, token, self.holding) {
                    Ok(added) => {
                        self.next_token += 1;
                        if let Some(entry) = self.outputs.card(token)
                            && let Err(e) = self.poller.add(&entry.card, token)
                        {
                            warning!("card {name}: {e}");
                        }
                        self.unready.retain(|(unready, _, _)| *unready != name);
                        self.added(added);
                    }
                    Err(e) => self.not_added(name, &e),
                }
            }
            (Change::Removed, Device::Card(name)) => {
                self.unready.retain(|(unready, _, _)| *unready != name);
                if let Some((_, removed)) = self.outputs.remove_card(&name) {
                    for id in &removed {
                        self.views.retain(|(view, _)| view != id);
                        self.themed.remove(id);
                        self.feed(Event::OutputRemoved(*id));
                    }
                    if !removed.is_empty() {
                        self.outputs_changed();
                    }
                }
            }
            (Change::Changed, Device::Card(name)) => {
                let (added, removed) = self.outputs.rescan(&name);
                for id in &removed {
                    self.views.retain(|(view, _)| view != id);
                    self.themed.remove(id);
                    self.feed(Event::OutputRemoved(*id));
                }
                let only_removed = added.is_empty() && !removed.is_empty();
                self.added(added);
                if only_removed {
                    self.outputs_changed();
                }
            }
            (Change::Added, Device::Input(name)) => {
                let token = self.next_token;
                match self.keyboards.add(&self.dev, &name, token) {
                    Ok(Some(keyboard)) => {
                        self.next_token += 1;
                        if let Err(e) = self.poller.add(&keyboard.device, token) {
                            warning!("keyboard {name}: {e}");
                        }
                        if let Some(repeat) = self.keyboards.repeat() {
                            self.keys.set_repeat(repeat);
                        }
                    }
                    Ok(None) => {}
                    Err(e) => debug!("input {name}: {e}"),
                }
            }
            (Change::Removed, Device::Input(name)) => {
                self.keyboards.remove(&name);
            }
            (Change::Changed, Device::Input(_)) => {}
        }
    }

    /// New outputs. The first that are found decide the bridge frame, with
    /// the mode that is lit (docs/design/handoff.md, "The bridge frame"). A
    /// dark one gets the bridge frame at once: a driver that took over from
    /// simpledrm left it off, and it shows nothing until Mlem draws.
    fn added(&mut self, added: Vec<Added>) {
        if !added.is_empty() && !self.handoff.decided() {
            let lit = added.iter().find(|output| !output.dark).map(|output| output.size);
            self.handoff.decide(lit);
        }
        let any = !added.is_empty();
        for output in added {
            self.feed(Event::OutputAdded(output.id));
            if output.dark {
                self.feed(Event::OutputDark(output.id));
            }
        }
        if any {
            self.outputs_changed();
        }
    }

    fn keyboard(&mut self, token: u64) {
        let keys = match self.keyboards.read(token) {
            Ok(keys) => keys,
            Err(_) => return,
        };
        let now = clock::monotonic();
        for key in keys {
            match key.state {
                KeyState::Down => {
                    let press = self.keys.press(key.code, now);
                    // Not grabbed: the console has the keys, and the kernel
                    // does SysRq, Ctrl+Alt+Delete and the VT switch itself.
                    if self.holding {
                        self.pressed(press);
                    }
                }
                KeyState::Up => self.keys.release(key.code),
                // Mlem repeats keys by itself (docs/design/input.md, "Keyboards").
                KeyState::Repeated => {}
            }
            self.locks_changed();
        }
    }

    fn pressed(&mut self, press: Press) {
        match press {
            Press::Nothing => {}
            Press::Text(text) => {
                for c in text.chars() {
                    self.typing = Some(c);
                    self.feed(Event::Edit(Edit::Insert));
                    self.typing = None;
                }
            }
            Press::Edit(edit) => self.feed(Event::Edit(edit)),
            Press::End | Press::SwitchVt(_) | Press::CtrlAltDelete if self.trying => {
                info!("{press:?}: mlem try ends");
                self.feed(Event::Terminate);
            }
            Press::End => {}
            Press::SwitchVt(target) => {
                if !self.real_root && !self.proc.exists(INITRD_RELEASE) {
                    info!("PID 1 is in the real root");
                    self.real_root = true;
                    self.feed(Event::RealRoot);
                }
                self.feed(Event::SwitchVt(target));
            }
            Press::CtrlAltDelete => self.feed(Event::CtrlAltDelete),
            Press::SysRq(function) => self.sysrq(function),
        }
    }

    /// What the kernel would do with Alt+SysRq and that key, if
    /// `kernel.sysrq` allows it: the grab keeps the keys from the kernel.
    fn sysrq(&self, function: char) {
        let setting = self
            .proc
            .read("sys/kernel/sysrq", 64)
            .ok()
            .and_then(|text| String::from_utf8_lossy(&text).trim().parse::<u32>().ok());
        let Some(setting) = setting else { return };
        if !mlem_core::sysrq::allowed(setting, function) {
            info!("SysRq {function} is not allowed by kernel.sysrq = {setting}");
            return;
        }
        info!("SysRq {function}");
        if let Err(e) = self.proc.write("sysrq-trigger", &[function as u8], 0o200) {
            warning!("SysRq {function}: {e}");
        }
    }

    /// The prompt shows Caps Lock and the layout; the keyboards' lights
    /// follow the locks.
    fn locks_changed(&mut self) {
        self.keyboards.set_leds(self.keys.leds(), false);
        let locks = Locks { caps_lock: self.keys.caps_lock(), layout: self.keys.layout() };
        if locks != self.locks {
            self.locks = locks.clone();
            self.feed(Event::Locks(locks));
        }
    }

    /// Gives the event to the state machine, and does what it says, with
    /// whatever that leads to. Events that actions lead to wait their turn.
    fn feed(&mut self, event: Event) {
        self.queue.push_back(event);
        if self.draining {
            return;
        }
        self.draining = true;
        while let Some(event) = self.queue.pop_front() {
            let now = Time(clock::monotonic());
            if !matches!(event, Event::Edit(_) | Event::Flipped(_) | Event::RendererDrew { .. }) {
                debug!("event {}", described(&event));
            }
            for action in self.splash.on(event, now) {
                if !matches!(
                    action,
                    Action::Secret(_)
                        | Action::Draw { .. }
                        | Action::Tell(_)
                        | Action::Show { .. }
                        | Action::Shown { .. }
                ) {
                    debug!("action {action:?}");
                }
                self.act(action);
            }
            if std::mem::take(&mut self.ungrab_after) {
                self.grab(false);
            }
        }
        self.draining = false;
    }

    /// The only place that changes the world.
    fn act(&mut self, action: Action) {
        match action {
            Action::Ready => {
                if let Err(e) = self.notifier.ready() {
                    warning!("cannot tell systemd that Mlem is ready: {e}");
                }
                let after = clock::monotonic().saturating_sub(self.started);
                info!("ready, {} ms after the start", after.as_millis());
            }
            Action::Hold => self.hold(),
            Action::LetGo { console } => self.let_go(console),
            Action::Draw { output, view } => {
                // Once for each change: the frames are not logged.
                if self.themed.remove(&output) {
                    info!("output {}: the plain look stands in for the theme", output.0);
                }
                let Some(size) = self.outputs.size(output) else {
                    self.queue.push_back(Event::OutputRemoved(output));
                    return;
                };
                let echoed = view.prompt.as_ref().filter(|prompt| prompt.echo).map(|_| self.secret.as_str());
                let (plain, bridge) = (&self.plain, self.handoff.on(size));
                let drawn = self.outputs.draw(output, clock::monotonic(), |canvas| {
                    plain.paint(canvas, &view, echoed, bridge);
                });
                match drawn {
                    Ok(true) => self.queue.push_back(Event::Flipped(output)),
                    Ok(false) => {}
                    Err(()) => {
                        self.views.retain(|(id, _)| *id != output);
                        self.queue.push_back(Event::OutputRemoved(output));
                        return;
                    }
                }
                match self.views.iter_mut().find(|(id, _)| *id == output) {
                    Some((_, shown)) => *shown = view,
                    None => self.views.push((output, view)),
                }
            }
            Action::Secret(SecretEdit::Insert) => {
                let kept = self.typing.take().is_some_and(|c| self.secret.push(c));
                if !kept {
                    // The state machine's count and the buffer would differ.
                    error!("a character could not be kept: the field is cleared");
                    self.secret.wipe();
                    self.queue.push_back(Event::Edit(Edit::Clear));
                }
            }
            Action::Secret(SecretEdit::Erase) => {
                self.secret.pop();
            }
            Action::Secret(SecretEdit::Wipe) => self.secret.wipe(),
            Action::Answer { socket } => {
                let file = self.agent.file_of(&socket).unwrap_or("?").to_owned();
                match self.agent.answer(&socket, &self.secret) {
                    Ok(()) => info!("request {file} answered through {socket}"),
                    Err(e) => warning!("request {file} cannot be answered through {socket}: {e}"),
                }
            }
            Action::Reply { connection, reply } => self.plymouth.reply(connection, reply, &self.secret),
            Action::Deactivate { console } => self.deactivate(console),
            Action::Close => {
                self.outputs.close_all(true);
                self.views.clear();
                self.forget_record();
            }
            Action::AllowSwitch => {
                self.holding = false;
                self.outputs.master(false);
                self.grab(false);
                if let Some(vt) = &self.vt
                    && let Err(e) = vt.release()
                {
                    warning!("tty{}: cannot let it switch away: {e}", vt.number());
                }
                info!("switched away from tty{}", self.vt.as_ref().map_or(0, Vt::number));
            }
            Action::TakeBack => {
                if let Some(vt) = &self.vt
                    && let Err(e) = vt.acquire()
                {
                    warning!("tty{}: cannot acknowledge the switch back: {e}", vt.number());
                }
                self.outputs.master(true);
                self.holding = true;
                self.grab(true);
                info!("back on tty{}", self.vt.as_ref().map_or(0, Vt::number));
            }
            Action::SwitchVt(target) => {
                if let Some(vt) = &self.vt
                    && let Err(e) = vt.activate(target)
                {
                    warning!("cannot switch to tty{target}: {e}");
                }
            }
            Action::CtrlAltDelete => {
                info!("Ctrl+Alt+Delete: SIGINT to PID 1");
                if let Err(e) = mlem_sys::process::ctrl_alt_delete() {
                    warning!("Ctrl+Alt+Delete: {e}");
                }
            }
            Action::StartRenderer { entry } => {
                let outputs = self.renderer_outputs();
                let Some(renderer) = &mut self.renderer else { return };
                let (plain, handoff) = (&self.plain, &self.handoff);
                let paint = |output: &NewOutput, canvas: kms::Canvas<'_>| {
                    plain.paint(canvas, &View::default(), None, handoff.on(output.size))
                };
                if let Err(e) = renderer.start(entry, outputs, &paint, &self.poller, clock::monotonic()) {
                    warning!("the renderer cannot be started: {e}");
                    self.queue.push_back(Event::RendererGone);
                }
            }
            Action::StopRenderer => {
                if let Some(renderer) = &mut self.renderer {
                    renderer.stop(&self.poller);
                }
                self.themed.clear();
            }
            Action::Tell(view) => {
                if let Some(renderer) = &self.renderer {
                    renderer.tell(mlem_core::renderer::view(&view, self.secret.as_str()));
                }
            }
            Action::Show { output, whole } => {
                let Some(renderer) = self.renderer.as_mut().filter(|renderer| renderer.has(output)) else {
                    self.queue.push_back(Event::Flipped(output));
                    return;
                };
                let drawn = self.outputs.draw(output, clock::monotonic(), |canvas| {
                    renderer.copy(output, whole, canvas);
                });
                match drawn {
                    Ok(true) => self.queue.push_back(Event::Flipped(output)),
                    Ok(false) => {}
                    Err(()) => {
                        self.views.retain(|(id, _)| *id != output);
                        self.themed.remove(&output);
                        self.queue.push_back(Event::OutputRemoved(output));
                        return;
                    }
                }
                if self.themed.insert(output) {
                    info!("output {}: the theme", output.0);
                }
            }
            Action::Shown { output } => {
                if let Some(renderer) = &self.renderer {
                    renderer.shown(output);
                }
            }
            Action::Save(_) if self.trying => {}
            Action::Save(boot) => self.save(boot),
            Action::Exit => {
                self.forget_record();
                let _ = self.notifier.stopping();
                self.exit = true;
            }
        }
    }

    /// The end of the boot: what it was like, for `mlem save`, and the
    /// bundle, for the splash at shutdown.
    fn save(&mut self, boot: mlem_core::state::Boot) {
        let started = clock::monotonic();
        let outputs = self.outputs.shown().into_iter().map(|(_, connector, mode)| Seen { connector, mode }).collect();
        let (units, end_ms, waiting_ms) = (boot.units.len(), boot.end_ms, boot.waiting_ms);
        match kept::write_boot(&self.run, &State { boots: vec![boot], outputs }) {
            Ok(()) => {
                info!("the boot took {end_ms} ms without {waiting_ms} ms of waiting, {units} units: in /run/mlem")
            }
            Err(e) => warning!("boot.toml: {e}"),
        }
        if let Some(bundle) = &self.bundle {
            match kept::keep_bundle(&self.run, bundle, BUNDLE_LIMIT) {
                Ok(bytes) => {
                    let after = clock::monotonic().saturating_sub(started);
                    info!("the bundle, {} KiB, is kept for the shutdown, in {} ms", bytes >> 10, after.as_millis());
                }
                Err(e) => warning!("the bundle cannot be kept for the shutdown: {e}"),
            }
        }
    }

    /// The VT first, so that nothing of the console is seen from now on;
    /// then master of every card, then the keyboards.
    fn hold(&mut self) {
        // After `reactivate`, the display manager has let go of the screen.
        self.forget_record();
        if let Some(vt) = &self.vt {
            let result = vt.set_switching(Some(self.vt_signals)).and_then(|()| vt.set_display(Display::Graphics));
            match result {
                Ok(()) => info!("tty{} in graphics mode, switches asked first", vt.number()),
                Err(e) => warning!("tty{}: {e}", vt.number()),
            }
        }
        self.outputs.master(true);
        if let Some(leds) = self.keyboards.first_leds() {
            self.keys.set_locks(leds);
        }
        self.holding = true;
        self.grab(true);
    }

    /// Keyboards first, so that keys reach the console again; then the
    /// cards; then the VT.
    fn let_go(&mut self, console: bool) {
        self.holding = false;
        self.grab(false);
        self.outputs.close_all(true);
        self.views.clear();
        self.outputs.master(false);
        self.vt_after(console);
    }

    /// `plymouth deactivate` or `hide-splash`: as [`Self::let_go`], but the
    /// buffers are kept, to be shown again (docs/design/handoff.md, rule 7).
    /// The frame on its way reaches the screen first. The cards and the VT
    /// are given up before the answer, the keyboards after it: letting go
    /// of a grab waits for the kernel's RCU, some 13 ms for each keyboard
    /// *(VM)*, and the display manager needs only the cards to go on. For
    /// `deactivate`, the handoff record is written before the answer too.
    fn deactivate(&mut self, console: bool) {
        if self.holding {
            self.holding = false;
            for id in self.outputs.finish_flips(FINISH_FLIPS) {
                self.queue.push_back(Event::Flipped(id));
            }
            self.outputs.master(false);
            self.ungrab_after = true;
        }
        self.vt_after(console);
        if !console && self.record {
            self.write_record();
        }
    }

    /// What every output shows, drawn again into memory, and the bridge
    /// frame under it. Drawn again, not read back: reading a buffer the
    /// card maps write-combined is slow, and an answer that is shown as it
    /// is typed stays out of the file.
    fn write_record(&mut self) {
        let started = clock::monotonic();
        let mut outputs = Vec::new();
        for (id, connector, size) in self.outputs.shown() {
            let view = self.views.iter().find(|(shown, _)| *shown == id).map(|(_, view)| view.clone());
            let (width, height) = size;
            let pitch = width as usize * 4;
            let mut pixels = vec![0; pitch * height as usize];
            let themed = self.themed.contains(&id).then(|| self.renderer.as_ref()?.frame(id)).flatten();
            match themed {
                // The renderer's memory has rows of the same size.
                Some(frame) if frame.len() == pixels.len() => pixels.copy_from_slice(frame),
                _ => {
                    let canvas = kms::Canvas { pixels: &mut pixels, width, height, pitch };
                    self.plain.paint(canvas, &view.unwrap_or_default(), None, self.handoff.on(size));
                }
            }
            let output = RecordedOutput { connector, mode: size, frame: None, bridge: self.handoff.bridge() };
            outputs.push((output, id.0, pixels));
        }
        if outputs.is_empty() {
            return;
        }
        let count = outputs.len();
        match record::write(&self.run, outputs) {
            Ok(frames) => {
                self.recorded = true;
                let after = clock::monotonic().saturating_sub(started);
                info!("handoff record: {count} outputs, {frames} frames, in {} ms", after.as_millis());
            }
            Err(e) => warning!("handoff record: {e}"),
        }
    }

    /// Deletes the handoff record, if there is one.
    fn forget_record(&mut self) {
        if std::mem::take(&mut self.recorded) {
            match record::remove(&self.run) {
                Ok(()) => info!("handoff record deleted"),
                Err(e) => warning!("handoff record: {e}"),
            }
        }
    }

    /// With `console`, the VT shows text again. Without, it keeps graphics
    /// mode and Mlem's picture, for the display manager, and the kernel
    /// switches it again by itself. Graphics mode is set again: systemd's
    /// console agent puts the VT in text mode when it starts asking, even
    /// under Mlem *(VM)*, and in text mode the console's next scroll would
    /// put its own picture on screen once Mlem is no longer DRM master.
    fn vt_after(&self, console: bool) {
        let Some(vt) = &self.vt else { return };
        let result = if console {
            vt.give_back()
        } else {
            vt.set_switching(None).and_then(|()| vt.set_display(Display::Graphics))
        };
        match result {
            Ok(()) if console => info!("tty{} shows the console again", vt.number()),
            Ok(()) => info!("tty{} keeps the picture, and switches by itself", vt.number()),
            Err(e) => warning!("tty{}: {e}", vt.number()),
        }
    }

    fn grab(&mut self, grab: bool) {
        self.ungrab_after = false;
        self.keys.release_all();
        for token in self.keyboards.grab(grab) {
            debug!("keyboard {token} forgotten");
        }
        if grab {
            self.keyboards.set_leds(self.keys.leds(), true);
        }
        self.locks_changed();
    }
}

/// An event for the log, without the details of a request that are
/// logged when it arrives.
fn described(event: &Event) -> String {
    match event {
        Event::Asked(request) => format!("Asked({})", request.file),
        event => format!("{event:?}"),
    }
}

/// The bundle's pictures for the bridge frame, each by the SHA-256 of its file.
type Pictures = Vec<([u8; 32], Vec<u8>)>;

/// The keymap, the Compose table, the settings, the pictures and the
/// state of earlier boots from the bundle: the initramfs's, or, in the real
/// root, the copy the boot left in `/run/mlem`. Without a bundle, or with a
/// broken one, the keyboard is a US one, and every setting has its default.
fn read_bundle(run: &Dir, trying: Option<&Dir>) -> (Keymap, Config, Pictures, Option<File>, Option<String>) {
    let kept = format!("{}/{}", kept::FOLDER, kept::BUNDLE);
    let read = match trying {
        Some(folder) => folder.file(TRY_BUNDLE, Access::Read).map(|file| (file, "mlem try's folder".to_owned())),
        None => {
            File::open(BUNDLE).map(|file| (file, BUNDLE.to_owned())).or_else(|e| match run.file(&kept, Access::Read) {
                Ok(file) => Ok((file, format!("{kept} in /run"))),
                Err(_) => Err(e),
            })
        }
    };
    let read = read.and_then(|(file, path)| {
        mlem_sys::dir::read_at_most(&file, BUNDLE_LIMIT as usize).map(|bytes| (file, bytes, path))
    });
    let none = || (Keymap::default(), Config::default(), Vec::new(), None, None);
    let (file, bytes, path) = match read {
        Ok(read) => read,
        Err(e) => {
            warning!("no bundle: {e}");
            return none();
        }
    };
    let index = match Index::parse(&bytes, bytes.len() as u64) {
        Ok(index) => index,
        Err(problem) => {
            warning!("the bundle at {path} is not used: {problem}");
            return none();
        }
    };
    let entry =
        |name: &str| index.get(name).map(|entry| bytes[entry.offset as usize..][..entry.length as usize].to_vec());
    let text = |name: &str| entry(name).map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    info!("bundle: {} entries, from {path}", index.entries.len());
    // `mlem bundle` checked them: a problem here is a bundle of another version.
    let mut config = Config::default();
    if let Some(settings) = text(bundle::names::SETTINGS) {
        for problem in config.apply(std::path::Path::new(bundle::names::SETTINGS), &settings) {
            warning!("bundle: {problem}");
        }
    }
    let keymap = Keymap {
        keymap: text(bundle::names::KEYMAP),
        layouts: text(bundle::names::LAYOUTS),
        compose: entry(bundle::names::COMPOSE),
        compose_locale: text(bundle::names::COMPOSE_LOCALE),
    };
    let pictures = index
        .entries
        .iter()
        .filter_map(|entry| {
            let sha = mlem_core::sha256::from_hex(entry.name.strip_prefix(bundle::names::HANDOFF)?)?;
            Some((sha, bytes[entry.offset as usize..][..entry.length as usize].to_vec()))
        })
        .collect();
    let state = text(bundle::names::STATE);
    // Kept open for the renderer, which unpacks its theme from it.
    (keymap, config, pictures, Some(file), state)
}
