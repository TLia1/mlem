//! Mlem's daemon (docs/design/architecture.md): it holds the display, the
//! keyboard and the passphrase, and answers on Plymouth's socket. M1 draws
//! the plain look only.
//!
//! `mlemd` runs the loop of docs/design/input.md, "Input and the event
//! loop": it turns what happens into the state machine's events, and does
//! what its actions say, in [`Daemon::act`] and nowhere else.
//!
//! `mlemd restore-console` is the unit's `ExecStopPost=`: after a crash or
//! a kill, it gives the console back (docs/design/robustness.md).
//!
//! Called `plymouth`, it is Plymouth's command, for the initramfs
//! ([`plymouth::command`]).

#![forbid(unsafe_code)]

mod agent;
mod keyboards;
mod keys;
mod log;
mod outputs;
mod plain;
mod plymouth;

use std::collections::VecDeque;
use std::ffi::c_int;
use std::io;
use std::process::ExitCode;
use std::time::Duration;

use mlem_core::bundle::{self, Index};
use mlem_core::config::Config;
use mlem_core::secret::Passphrase;
use mlem_core::uevent::{Change, Device, Uevent};
use mlem_core::{Action, Edit, Event, Locks, SecretEdit, Splash, Time};
use mlem_sys::input::KeyState;
use mlem_sys::notify::Notifier;
use mlem_sys::poller::Poller;
use mlem_sys::process::Process;
use mlem_sys::signals::{self, Signals};
use mlem_sys::uevent::Uevents;
use mlem_sys::vt::{Display, Vt};
use mlem_sys::{Dir, clock, kms, memory};

use crate::agent::Agent;
use crate::keyboards::Keyboards;
use crate::keys::{Keymap, Keys, Press};
use crate::log::{debug, error, info, warning};
use crate::outputs::Outputs;
use crate::plain::Plain;

/// Where `mlem bundle` puts it in the initramfs (docs/development/packaging.md).
const BUNDLE: &str = "/usr/lib/mlem/bundle";
const BUNDLE_LIMIT: u64 = 64 << 20;
/// A card whose driver is still registering it is tried again this often,
/// for this long.
const UNREADY_EVERY: Duration = Duration::from_millis(10);
const UNREADY_FOR: Duration = Duration::from_secs(2);

/// What woke the loop.
const SIGNALS: u64 = 1;
const UEVENTS: u64 = 2;
const AGENT: u64 = 3;
const PLYMOUTH: u64 = 4;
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
        None => match Daemon::start() {
            Ok(mut daemon) => {
                let result = daemon.run();
                if let Err(e) = &result {
                    error!("{e}");
                    // As SIGTERM would: wipe, let go, give the console back.
                    daemon.feed(Event::Terminate);
                }
                if result.is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
            }
            Err(e) => {
                error!("cannot start: {e}");
                ExitCode::FAILURE
            }
        },
        Some("restore-console") => restore_console(),
        Some(other) => {
            error!("there is no command {other:?}: mlemd takes none, or restore-console");
            ExitCode::from(2)
        }
    }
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
}

impl Daemon {
    fn start() -> io::Result<Self> {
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
        let (keymap, config) = read_bundle();
        let keys = Keys::new(keymap);
        let uevents = Uevents::open()?;
        let agent = Agent::new(&run)?;
        // Before systemd hears that Mlem is ready: units ordered after it
        // find the socket.
        let plymouth = plymouth::Socket::listen();
        let vt = match Vt::in_front(&dev, &sys) {
            Ok(vt) => Some(vt),
            Err(e) => {
                warning!("no VT: {e}");
                None
            }
        };
        let poller = Poller::new()?;
        poller.add(&signals, SIGNALS)?;
        poller.add(&uevents, UEVENTS)?;
        poller.add(&agent.watch, AGENT)?;
        if let Some(listener) = &plymouth.listener {
            poller.add(listener, PLYMOUTH)?;
        }
        let now = clock::monotonic();
        let watchdog = notifier.watchdog_every().map(|every| (now + every, every));
        Ok(Self {
            dev,
            proc,
            poller,
            signals,
            vt_signals,
            uevents,
            agent,
            plymouth,
            notifier,
            watchdog,
            vt,
            outputs: Outputs::default(),
            keyboards: Keyboards::default(),
            keys,
            plain: Plain::with(&config),
            splash: Splash::new(),
            secret,
            typing: None,
            queue: VecDeque::new(),
            draining: false,
            locks: Locks::default(),
            holding: false,
            ungrab_after: false,
            real_root: false,
            unready: Vec::new(),
            started,
            askers: Vec::new(),
            next_token: DEVICES,
            exit: false,
        })
    }

    fn run(&mut self) -> io::Result<()> {
        info!("started on tty{}", self.vt.as_ref().map_or(0, Vt::number));
        // What is there already; uevents bring the rest.
        self.scan_devices();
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
            PLYMOUTH => self.plymouth.accept(&self.poller, &mut self.next_token),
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
                        for id in added {
                            self.feed(Event::OutputAdded(id));
                        }
                    }
                    Err(e) => self.not_added(name, &e),
                }
            }
            (Change::Removed, Device::Card(name)) => {
                self.unready.retain(|(unready, _, _)| *unready != name);
                if let Some((_, removed)) = self.outputs.remove_card(&name) {
                    for id in removed {
                        self.feed(Event::OutputRemoved(id));
                    }
                }
            }
            (Change::Changed, Device::Card(name)) => {
                let (added, removed) = self.outputs.rescan(&name);
                for id in removed {
                    self.feed(Event::OutputRemoved(id));
                }
                for id in added {
                    self.feed(Event::OutputAdded(id));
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
            if !matches!(event, Event::Edit(_) | Event::Flipped(_)) {
                debug!("event {}", described(&event));
            }
            for action in self.splash.on(event, now) {
                if !matches!(action, Action::Secret(_) | Action::Draw { .. }) {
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
                let echoed = view.prompt.as_ref().filter(|prompt| prompt.echo).map(|_| self.secret.as_str());
                let plain = &self.plain;
                match self.outputs.draw(output, clock::monotonic(), |canvas| plain.paint(canvas, &view, echoed)) {
                    Ok(true) => self.queue.push_back(Event::Flipped(output)),
                    Ok(false) => {}
                    Err(()) => self.queue.push_back(Event::OutputRemoved(output)),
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
            Action::Answer { socket } => match self.agent.answer(&socket, &self.secret) {
                Ok(()) => info!("answered through {socket}"),
                Err(e) => warning!("cannot answer through {socket}: {e}"),
            },
            Action::Reply { connection, reply } => self.plymouth.reply(connection, reply, &self.secret),
            Action::Deactivate { console } => self.deactivate(console),
            Action::Close => self.outputs.close_all(true),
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
            Action::Exit => {
                let _ = self.notifier.stopping();
                self.exit = true;
            }
        }
    }

    /// The VT first, so that nothing of the console is seen from now on;
    /// then master of every card, then the keyboards.
    fn hold(&mut self) {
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
        self.outputs.master(false);
        self.vt_after(console);
    }

    /// `plymouth deactivate` or `hide-splash`: as [`Self::let_go`], but the
    /// buffers are kept, to be shown again (docs/design/handoff.md, rule 7).
    /// The cards and the VT are given up before the answer, the keyboards
    /// after it: letting go of a grab waits for the kernel's RCU, some 13 ms
    /// for each keyboard *(VM)*, and the display manager needs only the
    /// cards to go on.
    fn deactivate(&mut self, console: bool) {
        if self.holding {
            self.holding = false;
            self.outputs.master(false);
            self.ungrab_after = true;
        }
        self.vt_after(console);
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

/// The keymap, the Compose table and the settings from the bundle. Without
/// a bundle, or with a broken one, the keyboard is a US one, and every
/// setting has its default.
fn read_bundle() -> (Keymap, Config) {
    let bytes =
        match std::fs::File::open(BUNDLE).and_then(|file| mlem_sys::dir::read_at_most(&file, BUNDLE_LIMIT as usize)) {
            Ok(bytes) => bytes,
            Err(e) => {
                warning!("no bundle at {BUNDLE}: {e}");
                return (Keymap::default(), Config::default());
            }
        };
    let index = match Index::parse(&bytes, bytes.len() as u64) {
        Ok(index) => index,
        Err(problem) => {
            warning!("the bundle at {BUNDLE} is not used: {problem}");
            return (Keymap::default(), Config::default());
        }
    };
    let entry =
        |name: &str| index.get(name).map(|entry| bytes[entry.offset as usize..][..entry.length as usize].to_vec());
    let text = |name: &str| entry(name).map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    info!("bundle: {} entries", index.entries.len());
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
    (keymap, config)
}
