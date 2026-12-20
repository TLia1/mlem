//! The splash as a state machine (docs/design/architecture.md, "The splash
//! is a state machine"): events go in, actions come out. It knows how many
//! characters were typed, never which: `mlemd` keeps those, and does what
//! [`Action::Secret`] and [`Action::Answer`] say with them.
//!
//! M1 has the plain look's events: outputs, the VT, keys, password
//! requests, `SIGTERM`, and time. M2 adds Plymouth's socket
//! (docs/design/compatibility.md, "The socket"). M3 adds outputs that show
//! nothing, which are given the bridge frame (docs/design/handoff.md). M4
//! adds the renderer: which output shows its frames, and when the plain
//! look takes over (docs/design/robustness.md).

#[cfg(test)]
mod tests;

use std::time::Duration;

use crate::ask::{Kind, Request};
use crate::plymouth;
use crate::secret::MAX_CHARS;

/// `CLOCK_MONOTONIC`, as systemd's `NotAfter=` has it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Time(pub Duration);

impl std::ops::Add<Duration> for Time {
    type Output = Self;

    fn add(self, other: Duration) -> Self {
        Self(self.0 + other)
    }
}

/// An output that `mlemd` can draw on: a connected monitor of a card, which
/// took Mlem's first commit without a mode-set, or may be given one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OutputId(pub u32);

/// How long a prompt waits for a screen before Mlem lets go of the display,
/// so that systemd's console agent can answer: a card that goes away and a
/// new one that takes over leave a moment without any.
pub const NO_SCREEN: Duration = Duration::from_secs(1);

/// The most messages shown at once (`plymouth display-message`): the
/// oldest goes first.
pub const MAX_MESSAGES: usize = 8;

/// How long an answered prompt stays, saying that it is being checked,
/// after systemd has taken the answer: a wrong passphrase brings a new
/// request with the same `Id`, and the prompt should not blink meanwhile.
/// It stays until the process that asked ends ([`Event::Exited`]), as
/// systemd-cryptsetup does once the disk is open, or asks again, which
/// takes about 2 s for each of the disk's key slots on a real machine. A
/// request that names no process gets [`CHECKING`].
pub const CHECKING_AT_MOST: Duration = Duration::from_secs(30);
pub const CHECKING: Duration = Duration::from_secs(3);

/// How long the plain look waits for a renderer that has been started
/// before it shows what the renderer would: about what Slint takes to load
/// a theme in the initramfs.
pub const RENDERER_WAIT: Duration = Duration::from_millis(300);

/// What happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The devices that were there at the start have been reported.
    Started,
    OutputAdded(OutputId),
    /// That output shows nothing: a driver that took over left its CRTC
    /// off. It gets a frame as soon as Mlem holds the display, the bridge
    /// frame if there is nothing else to show (docs/design/handoff.md,
    /// "simpledrm and the real driver").
    OutputDark(OutputId),
    /// It went away, or refused a frame; it keeps what it shows.
    OutputRemoved(OutputId),
    /// The last frame drawn on it is on screen.
    Flipped(OutputId),
    Asked(Request),
    /// The request's file has gone: answered, by Mlem or another agent, or
    /// given up.
    Withdrawn {
        file: String,
    },
    Edit(Edit),
    Locks(Locks),
    /// Somebody wants to switch to another VT (`VT_PROCESS`'s release signal).
    VtRelease,
    /// Mlem's VT is in front again.
    VtAcquire,
    /// Ctrl+Alt and a function key.
    SwitchVt(u32),
    /// A request on Plymouth's socket, from root. `connection` is
    /// `mlemd`'s number for the connection, never used twice.
    Plymouth {
        connection: u32,
        request: plymouth::Request,
    },
    /// That connection has closed.
    PlymouthClosed {
        connection: u32,
    },
    /// The initramfs is over: PID 1's root is the real one.
    RealRoot,
    /// A process that asked for a passphrase has ended (`PID=` of its
    /// request).
    Exited {
        pid: u32,
    },
    CtrlAltDelete,
    /// `SIGTERM`: leave, and give the console back.
    Terminate,
    /// A deadline from [`Splash::next_deadline`] has passed, or might have.
    Tick,
    /// The renderer has loaded its theme, and has its outputs.
    RendererReady,
    /// The renderer has drawn a frame for that output, and waits until it is
    /// shown. `entering` frames assume the bridge frame on screen before them.
    RendererDrew {
        output: OutputId,
        entering: bool,
    },
    /// It has ended: it crashed, or `mlemd` killed it because it hung or
    /// sent what it should not.
    RendererGone,
}

/// What a key does to a prompt (docs/design/input.md, "Keys"). A character
/// is only `Insert`: which one stays in `mlemd`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    Insert,
    /// Backspace.
    Erase,
    /// Ctrl+U.
    Clear,
    /// Enter.
    Submit,
    /// Esc: clears the field while a prompt is open.
    Escape,
}

/// The keyboard's state that a prompt shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Locks {
    pub caps_lock: bool,
    /// The active layout's short name, when there is more than one.
    pub layout: Option<String>,
}

/// What to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Tell systemd that the service has started (`READY=1`).
    Ready,
    /// Take the display: the VT in graphics mode and `VT_PROCESS`, every
    /// keyboard grabbed, master of every card.
    Hold,
    /// Give it up: keyboards free, every buffer let go with `CLOSEFB`,
    /// master given up. With `console`, the VT goes back to text, so that
    /// the console can be read; without, it stays in graphics mode, with
    /// the picture, and its switching goes back to the kernel.
    LetGo {
        console: bool,
    },
    /// Keyboards free and master given up, but the descriptors and the
    /// buffers kept, for [`Action::Hold`] to show again
    /// (docs/design/handoff.md, rule 7). The VT as with [`Action::LetGo`].
    Deactivate {
        console: bool,
    },
    /// Let the buffers that [`Action::Deactivate`] kept go, with `CLOSEFB`,
    /// and touch nothing else: the VT may be somebody else's by now.
    Close,
    /// Draw this on the output, over the bridge frame, and commit it. An
    /// empty view is the bridge frame alone.
    Draw {
        output: OutputId,
        view: View,
    },
    /// Do this to what was typed.
    Secret(SecretEdit),
    /// Send `+` and what was typed to this socket in the requests' folder.
    Answer {
        socket: String,
    },
    /// Answer a request on Plymouth's socket.
    Reply {
        connection: u32,
        reply: Reply,
    },
    /// The VT may switch away: master and keyboards given up, then `VT_RELDISP`.
    AllowSwitch,
    /// Mlem's VT is back: acknowledge it, take master and keyboards again.
    TakeBack,
    SwitchVt(u32),
    CtrlAltDelete,
    /// Start the renderer, and tell it the outputs and the view. Without
    /// `entry`, its first frame is the theme as it is after its entry: it
    /// takes the place of one that failed.
    StartRenderer {
        entry: bool,
    },
    StopRenderer,
    /// What the renderer should show now.
    Tell(View),
    /// Copy the renderer's frame of the output to the screen and commit it:
    /// all of it with `whole`, else what changed.
    Show {
        output: OutputId,
        whole: bool,
    },
    /// The renderer may draw that output's next frame.
    Shown {
        output: OutputId,
    },
    Exit,
}

/// What goes back on a connection to Plymouth's socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Ack,
    Nak,
    /// Mlem cannot ask: the client should ask some other way.
    NoAnswer,
    /// What was typed, as an answer ([`plymouth::answer_header`]).
    Typed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretEdit {
    /// Keep the character just typed.
    Insert,
    Erase,
    /// Forget all of it: the field was cleared, the prompt went away, or
    /// the answer was sent.
    Wipe,
}

/// What the screen shows. There is no field for what was typed, only for
/// how much: that is the rule that keeps the passphrase off the screen and,
/// from M4 on, out of the renderer (docs/design/architecture.md, "Messages").
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct View {
    pub prompt: Option<PromptView>,
    /// Plymouth's messages, the oldest first.
    pub messages: Vec<String>,
}

impl View {
    /// Nothing to show: the screen may keep what it has.
    pub fn is_empty(&self) -> bool {
        self.prompt.is_none() && self.messages.is_empty()
    }
}

/// A prompt, as docs/design/unlocking.md, "What the theme sees" has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptView {
    pub kind: Kind,
    pub message: String,
    /// The disk's name, if the question gives it.
    pub target: Option<String>,
    /// Characters typed so far.
    pub length: u32,
    /// What is typed may be shown: `mlemd` shows it from its own buffer.
    pub echo: bool,
    /// Wrong answers to this disk so far.
    pub failed: u32,
    /// The answer has gone to systemd, which is checking it.
    pub checking: bool,
    pub caps_lock: bool,
    pub layout: Option<String>,
    /// When the question expires, on `CLOCK_MONOTONIC`.
    pub not_after: Option<Time>,
    /// Other requests behind this one.
    pub waiting: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Display {
    /// Not Mlem's: no screen yet, or none any more.
    Free,
    Held,
    /// Another VT is in front.
    Away,
    /// Let go after `plymouth deactivate`, with the buffers kept, until
    /// `reactivate`. The VT is somebody else's.
    Deactivated,
    /// Let go after `plymouth hide-splash`, with the console shown, until
    /// `show-splash`.
    Hidden,
    /// After `Terminate` or `quit`.
    Gone,
}

#[derive(Debug)]
struct Output {
    id: OutputId,
    /// The view last drawn on it in the plain look; None before Mlem's first
    /// frame there, and while it shows the theme.
    drawn: Option<View>,
    /// A frame is on its way to the screen.
    flipping: bool,
    /// It showed nothing when it came: it needs a frame, even an empty one.
    dark: bool,
    look: Look,
    /// The renderer has drawn a frame for it, which waits to be shown;
    /// `true` if it is one of the entry's.
    frame: Option<bool>,
    /// The frame on its way is the renderer's, which is told when it is shown.
    acknowledge: bool,
    /// Somebody else drew on it: the theme's frame is copied whole again,
    /// from the renderer's memory, even if the renderer has drawn nothing new.
    stale: bool,
}

/// What Mlem last put on an output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Look {
    /// Nothing: it shows what was there before Mlem.
    Untouched,
    Plain,
    Theme,
}

impl Output {
    fn new(id: OutputId) -> Self {
        Self {
            id,
            drawn: None,
            flipping: false,
            dark: false,
            look: Look::Untouched,
            frame: None,
            acknowledge: false,
            stale: false,
        }
    }

    /// What it shows is the bridge frame, from before Mlem or Mlem's own.
    fn shows_bridge(&self) -> bool {
        match self.look {
            Look::Untouched => true,
            Look::Plain => self.drawn.as_ref().is_none_or(View::is_empty),
            Look::Theme => false,
        }
    }
}

/// The renderer, as far as the splash is concerned (docs/design/robustness.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Renderer {
    /// There is none: `mlem.theme=plain`, or it failed twice.
    Off,
    /// It starts when Mlem first holds the display.
    NotYet,
    /// Started at `since`; until `waited`, the plain look waits for it.
    Starting {
        since: Time,
        restarted: bool,
        waited: bool,
    },
    Ready {
        restarted: bool,
    },
}

#[derive(Debug)]
struct Prompt {
    request: Request,
    failed: u32,
    answered: bool,
    /// Asked on Plymouth's socket, on this connection, which takes the answer.
    connection: Option<u32>,
}

/// An answered request whose file has gone, while systemd checks the answer.
#[derive(Debug)]
struct Checking {
    view: PromptView,
    id: String,
    /// The process that asked, which ends once the disk is open.
    pid: Option<u32>,
    until: Time,
}

/// The splash's state. [`Splash::on`] is the only place that decides what
/// happens next.
#[derive(Debug)]
pub struct Splash {
    started: bool,
    display: Display,
    outputs: Vec<Output>,
    /// Open requests, the oldest first: it is the one shown.
    prompts: Vec<Prompt>,
    /// The file of the request that what was typed belongs to.
    typing_for: Option<String>,
    typed: u32,
    checking: Option<Checking>,
    /// Requests seen per `Id`: a second one is a retry after a wrong answer.
    seen: Vec<(String, u32)>,
    locks: Locks,
    real_root: bool,
    /// Since when a prompt has been open with the display held and no output.
    screenless_since: Option<Time>,
    messages: Vec<String>,
    /// [`Action::Deactivate`] kept the buffers, which [`Action::Close`] or
    /// [`Action::Hold`] has not taken care of yet.
    kept: bool,
    renderer: Renderer,
    /// What the renderer was last told; None: nothing since it started.
    told: Option<View>,
}

impl Default for Splash {
    fn default() -> Self {
        Self::new()
    }
}

impl Splash {
    pub fn new() -> Self {
        Self {
            started: false,
            display: Display::Free,
            outputs: Vec::new(),
            prompts: Vec::new(),
            typing_for: None,
            typed: 0,
            checking: None,
            seen: Vec::new(),
            locks: Locks::default(),
            real_root: false,
            screenless_since: None,
            messages: Vec::new(),
            kept: false,
            renderer: Renderer::Off,
            told: None,
        }
    }

    /// With a theme: the renderer starts when the display is first held.
    pub fn with_theme() -> Self {
        Self { renderer: Renderer::NotYet, ..Self::new() }
    }

    /// The only place that decides what happens next.
    pub fn on(&mut self, event: Event, now: Time) -> Vec<Action> {
        let mut actions = Vec::new();
        if self.display == Display::Gone {
            return actions;
        }
        // An expired question takes no answer, nor keys.
        self.expire(now);
        self.forget_stale(&mut actions);
        match event {
            Event::Started if self.started => {}
            Event::Started => {
                self.started = true;
                if !self.outputs.is_empty() {
                    self.hold(&mut actions);
                }
                actions.push(Action::Ready);
            }
            Event::OutputAdded(id) => {
                if !self.outputs.iter().any(|output| output.id == id) {
                    self.outputs.push(Output::new(id));
                }
                if self.started && self.display == Display::Free {
                    self.hold(&mut actions);
                }
            }
            Event::OutputDark(id) => {
                if let Some(output) = self.outputs.iter_mut().find(|output| output.id == id) {
                    output.dark = true;
                }
            }
            Event::OutputRemoved(id) => self.outputs.retain(|output| output.id != id),
            Event::Flipped(id) => {
                if let Some(output) = self.outputs.iter_mut().find(|output| output.id == id) {
                    output.flipping = false;
                    if std::mem::take(&mut output.acknowledge) {
                        actions.push(Action::Shown { output: id });
                    }
                }
            }
            Event::RendererReady => {
                if let Renderer::Starting { restarted, .. } = self.renderer {
                    self.renderer = Renderer::Ready { restarted };
                }
            }
            Event::RendererDrew { output, entering } => {
                if let Some(output) = self.outputs.iter_mut().find(|known| known.id == output) {
                    output.frame = Some(entering);
                }
            }
            Event::RendererGone => self.renderer_gone(now, &mut actions),
            Event::Asked(request) => self.asked(request),
            Event::Exited { pid } => {
                if self.checking.as_ref().is_some_and(|checking| checking.pid == Some(pid)) {
                    self.checking = None;
                }
            }
            Event::Withdrawn { file } => self.withdrawn(&file, now),
            Event::Edit(edit) => self.edit(edit, &mut actions),
            Event::Locks(locks) => self.locks = locks,
            Event::VtRelease => {
                if self.display == Display::Held {
                    self.display = Display::Away;
                    actions.push(Action::AllowSwitch);
                }
            }
            Event::VtAcquire => {
                if self.display == Display::Away {
                    self.display = Display::Held;
                    actions.push(Action::TakeBack);
                    // Somebody else drew meanwhile: every output needs a frame.
                    for output in &mut self.outputs {
                        redraw(output, self.renderer);
                    }
                }
            }
            Event::SwitchVt(target) => {
                // Only once in the real root: in the initramfs there is nothing on the other VTs.
                if self.real_root && self.display == Display::Held {
                    actions.push(Action::SwitchVt(target));
                }
            }
            Event::RealRoot => self.real_root = true,
            Event::CtrlAltDelete => actions.push(Action::CtrlAltDelete),
            Event::Terminate => {
                self.leave(true, &mut actions);
                return actions;
            }
            Event::Plymouth { connection, request: plymouth::Request::Quit { retain } } => {
                // The answer comes once Mlem has let go: Mrrp's greeter
                // draws right after (docs/design/handoff.md, "To the display manager").
                self.leave(!retain, &mut actions);
                actions.insert(actions.len() - 1, Action::Reply { connection, reply: Reply::Ack });
                return actions;
            }
            Event::Plymouth { connection, request } => self.plymouth(connection, request, &mut actions),
            Event::PlymouthClosed { connection } => {
                let file = plymouth_file(connection);
                self.prompts.retain(|prompt| prompt.request.file != file);
            }
            Event::Tick => {}
        }
        self.expire(now);
        self.settle(now, &mut actions);
        actions
    }

    /// When [`Event::Tick`] is due next.
    pub fn next_deadline(&self) -> Option<Time> {
        if self.display == Display::Gone {
            return None;
        }
        let expiring = self.prompts.iter().filter_map(|prompt| prompt.request.not_after);
        let checking = self.checking.as_ref().map(|checking| checking.until);
        let screenless = self.screenless_since.map(|since| since + NO_SCREEN);
        let renderer = match self.renderer {
            Renderer::Starting { since, waited: false, .. } => Some(since + RENDERER_WAIT),
            _ => None,
        };
        expiring.chain(checking).chain(screenless).chain(renderer).min()
    }

    /// What the screen should show now.
    pub fn view(&self) -> View {
        let prompt = match (self.prompts.first(), &self.checking) {
            (Some(prompt), _) => Some(PromptView {
                kind: prompt.request.kind,
                message: prompt.request.message.clone(),
                target: prompt.request.target.clone(),
                length: if self.typing_for.as_deref() == Some(&prompt.request.file) { self.typed } else { 0 },
                echo: prompt.request.echo,
                failed: prompt.failed,
                checking: prompt.answered,
                caps_lock: self.locks.caps_lock,
                layout: self.locks.layout.clone(),
                not_after: prompt.request.not_after,
                waiting: u32::try_from(self.prompts.len() - 1).unwrap_or(u32::MAX),
            }),
            (None, Some(checking)) => Some(PromptView {
                caps_lock: self.locks.caps_lock,
                layout: self.locks.layout.clone(),
                ..checking.view.clone()
            }),
            (None, None) => None,
        };
        View { prompt, messages: self.messages.clone() }
    }

    /// How many characters `mlemd` should hold.
    pub fn typed(&self) -> u32 {
        self.typed
    }

    fn hold(&mut self, actions: &mut Vec<Action>) {
        self.display = Display::Held;
        actions.push(Action::Hold);
    }

    /// After `reactivate` or `show-splash`: the display again, if there is
    /// a screen. Every output Mlem had drawn on needs a frame, since
    /// somebody else may have drawn there.
    fn take_back(&mut self, actions: &mut Vec<Action>) {
        if !self.started || self.outputs.is_empty() {
            if self.kept {
                actions.push(Action::Close);
                self.kept = false;
            }
            self.display = Display::Free;
            return;
        }
        self.hold(actions);
        if self.kept {
            self.kept = false;
            for output in self.outputs.iter_mut().filter(|output| output.look != Look::Untouched) {
                redraw(output, self.renderer);
            }
        }
    }

    /// Lets go of the display, keeping the buffers: what was typed is wiped,
    /// since the keyboard is let go too.
    fn deactivate(&mut self, console: bool, to: Display, actions: &mut Vec<Action>) {
        self.wipe(actions);
        if matches!(self.display, Display::Held | Display::Away) {
            actions.push(Action::Deactivate { console });
            self.kept = true;
        }
        self.display = to;
    }

    fn wipe(&mut self, actions: &mut Vec<Action>) {
        if self.typed > 0 {
            actions.push(Action::Secret(SecretEdit::Wipe));
        }
        self.typed = 0;
        self.typing_for = None;
    }

    /// `SIGTERM` or `quit`: wipe, let go, and exit. After `deactivate` or
    /// `hide-splash` the VT is not touched again (docs/design/handoff.md, rule 7).
    fn leave(&mut self, console: bool, actions: &mut Vec<Action>) {
        if matches!(self.renderer, Renderer::Starting { .. } | Renderer::Ready { .. }) {
            actions.push(Action::StopRenderer);
        }
        self.renderer = Renderer::Off;
        actions.push(Action::Secret(SecretEdit::Wipe));
        self.typed = 0;
        self.typing_for = None;
        match self.display {
            Display::Held | Display::Away => actions.push(Action::LetGo { console }),
            Display::Deactivated | Display::Hidden if self.kept => actions.push(Action::Close),
            _ => {}
        }
        self.kept = false;
        self.display = Display::Gone;
        actions.push(Action::Exit);
    }

    /// Every request of Plymouth's but `quit` (docs/design/compatibility.md,
    /// "The socket"). Each gets its answer at once, except a prompt, which
    /// gets it when it is answered.
    fn plymouth(&mut self, connection: u32, request: plymouth::Request, actions: &mut Vec<Action>) {
        use plymouth::Request as R;
        if let R::Password(message) | R::Question(message) = &request
            && matches!(self.display, Display::Held | Display::Away)
        {
            self.plymouth_prompt(connection, message.clone(), matches!(request, R::Question(_)));
            return;
        }
        let reply = match request {
            R::Ping
            | R::Update(_)
            | R::ChangeMode(_)
            | R::SystemUpdate(_)
            | R::SystemInitialized
            | R::PauseProgress
            | R::UnpauseProgress
            | R::NewRoot(_)
            | R::Error => Reply::Ack,
            R::HasActiveVt => {
                if self.display == Display::Held {
                    Reply::Ack
                } else {
                    Reply::Nak
                }
            }
            R::ShowMessage(text) => {
                if !self.messages.contains(&text) {
                    if self.messages.len() == MAX_MESSAGES {
                        self.messages.remove(0);
                    }
                    self.messages.push(text);
                }
                Reply::Ack
            }
            R::HideMessage(text) => {
                self.messages.retain(|message| *message != text);
                Reply::Ack
            }
            // The bundle is read once; keys belong to the prompt.
            R::Reload | R::Keystroke(_) | R::KeystrokeRemove(_) | R::Unknown(..) => Reply::Nak,
            // Mlem keeps no passwords.
            R::CachedPassword => Reply::NoAnswer,
            // Nobody would see the prompt: the client asks some other way.
            R::Password(_) | R::Question(_) => Reply::NoAnswer,
            R::Deactivate => {
                if self.display != Display::Gone {
                    self.deactivate(false, Display::Deactivated, actions);
                }
                Reply::Ack
            }
            R::Reactivate => {
                if self.display == Display::Deactivated {
                    self.take_back(actions);
                }
                Reply::Ack
            }
            R::HideSplash => {
                if matches!(self.display, Display::Free | Display::Held | Display::Away) {
                    self.deactivate(true, Display::Hidden, actions);
                }
                Reply::Ack
            }
            R::ShowSplash => {
                if self.display == Display::Hidden {
                    self.take_back(actions);
                }
                Reply::Ack
            }
            R::Quit { .. } => unreachable!("handled in on()"),
        };
        actions.push(Action::Reply { connection, reply });
    }

    /// `plymouth ask-for-password` or `ask-question`, or a script that asks
    /// the same way. Asked again on the same connection, it is a retry
    /// after a wrong answer.
    fn plymouth_prompt(&mut self, connection: u32, message: String, question: bool) {
        let file = plymouth_file(connection);
        self.prompts.retain(|prompt| prompt.request.file != file);
        let request = Request {
            socket: String::new(),
            message,
            id: file.clone(),
            kind: if question { Kind::Question } else { Kind::Passphrase },
            target: None,
            echo: question,
            not_after: None,
            accept_cached: false,
            pid: None,
            file,
        };
        self.asked(request);
        if let Some(prompt) = self.prompts.last_mut() {
            prompt.connection = Some(connection);
        }
    }

    fn asked(&mut self, request: Request) {
        if let Some(prompt) = self.prompts.iter_mut().find(|prompt| prompt.request.file == request.file) {
            // The same file again: written once more, nothing is new.
            prompt.request = request;
            return;
        }
        let failed = match self.seen.iter_mut().find(|(id, _)| !request.id.is_empty() && *id == request.id) {
            Some((_, count)) => {
                *count += 1;
                *count - 1
            }
            None => {
                self.seen.push((request.id.clone(), 1));
                0
            }
        };
        if self.checking.as_ref().is_some_and(|checking| checking.id == request.id) {
            self.checking = None;
        }
        self.prompts.push(Prompt { request, failed, answered: false, connection: None });
    }

    fn withdrawn(&mut self, file: &str, now: Time) {
        let Some(index) = self.prompts.iter().position(|prompt| prompt.request.file == file) else { return };
        let prompt = self.prompts.remove(index);
        if prompt.answered && index == 0 {
            let mut view = self.view_of(&prompt);
            view.checking = true;
            // Answered: there is nothing left to count down.
            view.not_after = None;
            let pid = prompt.request.pid;
            let until = now + if pid.is_some() { CHECKING_AT_MOST } else { CHECKING };
            self.checking = Some(Checking { view, id: prompt.request.id.clone(), pid, until });
        }
    }

    fn view_of(&self, prompt: &Prompt) -> PromptView {
        PromptView {
            kind: prompt.request.kind,
            message: prompt.request.message.clone(),
            target: prompt.request.target.clone(),
            length: 0,
            echo: prompt.request.echo,
            failed: prompt.failed,
            checking: prompt.answered,
            caps_lock: self.locks.caps_lock,
            layout: self.locks.layout.clone(),
            not_after: prompt.request.not_after,
            waiting: 0,
        }
    }

    fn edit(&mut self, edit: Edit, actions: &mut Vec<Action>) {
        // Keys typed while no prompt is open are not kept (docs/design/unlocking.md, "The secret").
        if self.display != Display::Held {
            return;
        }
        let Some(prompt) = self.prompts.first_mut() else { return };
        if prompt.answered {
            return;
        }
        if self.typing_for.is_none() {
            // What was typed for another prompt has been wiped: see forget_stale.
            self.typing_for = Some(prompt.request.file.clone());
        }
        match edit {
            Edit::Insert => {
                if self.typed < MAX_CHARS {
                    self.typed += 1;
                    actions.push(Action::Secret(SecretEdit::Insert));
                }
            }
            Edit::Erase => {
                if self.typed > 0 {
                    self.typed -= 1;
                    actions.push(Action::Secret(SecretEdit::Erase));
                }
            }
            Edit::Clear | Edit::Escape => {
                if self.typed > 0 {
                    self.typed = 0;
                    actions.push(Action::Secret(SecretEdit::Wipe));
                }
            }
            Edit::Submit => {
                // An empty passphrase would only cost one of systemd's tries.
                if self.typed == 0 && !prompt.request.echo {
                    return;
                }
                prompt.answered = true;
                actions.push(match prompt.connection {
                    Some(connection) => Action::Reply { connection, reply: Reply::Typed },
                    None => Action::Answer { socket: prompt.request.socket.clone() },
                });
                actions.push(Action::Secret(SecretEdit::Wipe));
                self.typed = 0;
            }
        }
    }

    /// Forgets requests and the checking prompt once their time is up.
    fn expire(&mut self, now: Time) {
        self.prompts.retain(|prompt| prompt.request.not_after.is_none_or(|not_after| not_after > now));
        if self.checking.as_ref().is_some_and(|checking| checking.until <= now) {
            self.checking = None;
        }
    }

    /// The file of the prompt in front, if it takes keys.
    fn front(&self) -> Option<&str> {
        self.prompts.first().filter(|prompt| !prompt.answered).map(|prompt| prompt.request.file.as_str())
    }

    /// What was typed belongs to the prompt in front, or is wiped: that
    /// prompt was answered, withdrawn or expired, or another came first.
    fn forget_stale(&mut self, actions: &mut Vec<Action>) {
        if self.typing_for.is_some() && self.typing_for.as_deref() != self.front() {
            if self.typed > 0 {
                actions.push(Action::Secret(SecretEdit::Wipe));
            }
            self.typed = 0;
            self.typing_for = None;
        }
    }

    /// After every event: what was typed belongs to the prompt in front or
    /// is wiped, the display is let go if a prompt has had no screen for too
    /// long, and every output shows the view.
    fn settle(&mut self, now: Time, actions: &mut Vec<Action>) {
        self.forget_stale(actions);

        let waiting = self.display == Display::Held && self.outputs.is_empty() && self.front().is_some();
        match (waiting, self.screenless_since) {
            (false, _) => self.screenless_since = None,
            (true, None) => self.screenless_since = Some(now),
            (true, Some(since)) if since + NO_SCREEN <= now => {
                // A prompt that nobody can see: systemd's console agent asks too.
                self.screenless_since = None;
                if self.typed > 0 {
                    actions.push(Action::Secret(SecretEdit::Wipe));
                }
                self.typed = 0;
                self.typing_for = None;
                self.display = Display::Free;
                actions.push(Action::LetGo { console: true });
            }
            (true, Some(_)) => {}
        }

        // Plymouth's prompts cannot wait for the display to come back: the
        // client asks some other way.
        if !matches!(self.display, Display::Held | Display::Away) {
            let (plymouth, kept): (Vec<Prompt>, Vec<Prompt>) =
                self.prompts.drain(..).partition(|prompt| prompt.connection.is_some());
            self.prompts = kept;
            for prompt in plymouth.into_iter().filter(|prompt| !prompt.answered) {
                if let Some(connection) = prompt.connection {
                    actions.push(Action::Reply { connection, reply: Reply::NoAnswer });
                }
            }
        }

        if self.display == Display::Held && self.renderer == Renderer::NotYet {
            self.renderer = Renderer::Starting { since: now, restarted: false, waited: false };
            actions.push(Action::StartRenderer { entry: true });
        }
        if let Renderer::Starting { since, waited: waited @ false, .. } = &mut self.renderer
            && *since + RENDERER_WAIT <= now
        {
            *waited = true;
        }
        // The renderer always knows the view, so that it has the right
        // frame ready when the display is Mlem's again.
        let view = self.view();
        if matches!(self.renderer, Renderer::Starting { .. } | Renderer::Ready { .. })
            && self.told.as_ref() != Some(&view)
        {
            self.told = Some(view.clone());
            actions.push(Action::Tell(view.clone()));
        }
        if self.display != Display::Held {
            return;
        }
        let renderer = self.renderer;
        for output in &mut self.outputs {
            if output.flipping {
                continue;
            }
            if output.look == Look::Theme && output.stale && output.frame.is_none() {
                output.stale = false;
                output.flipping = true;
                actions.push(Action::Show { output: output.id, whole: true });
                continue;
            }
            // The entry fades from the bridge frame: elsewhere it would make
            // the picture jump, so the theme comes in with its first frame
            // after the entry, and the plain look stays until then.
            if output.frame == Some(true) && !output.shows_bridge() && output.look != Look::Theme {
                output.frame = None;
                actions.push(Action::Shown { output: output.id });
            }
            if output.frame.take().is_some() {
                let whole = output.look != Look::Theme || output.stale;
                output.look = Look::Theme;
                output.drawn = None;
                output.dark = false;
                output.stale = false;
                output.flipping = true;
                output.acknowledge = true;
                actions.push(Action::Show { output: output.id, whole });
                continue;
            }
            // The plain look, while there is no theme that shows the view.
            let plain = match renderer {
                Renderer::Off | Renderer::NotYet => true,
                Renderer::Starting { waited, .. } => waited || output.look == Look::Plain,
                Renderer::Ready { .. } => output.look == Look::Plain,
            };
            if !plain {
                continue;
            }
            // Rule 3 (docs/design/handoff.md): nothing is drawn until there
            // is something new, or the output shows nothing at all.
            let current = output.drawn.as_ref().map_or(view.is_empty() && !output.dark, |drawn| *drawn == view);
            if current {
                continue;
            }
            output.drawn = Some(view.clone());
            output.look = Look::Plain;
            output.flipping = true;
            actions.push(Action::Draw { output: output.id, view: view.clone() });
        }
    }

    /// The renderer has ended: it is started once more, without its entry,
    /// and after that the plain look takes over (docs/design/themes.md,
    /// "Failure and fallback"). Its frames on screen stay until something
    /// else is drawn.
    fn renderer_gone(&mut self, now: Time, actions: &mut Vec<Action>) {
        for output in &mut self.outputs {
            output.frame = None;
            output.acknowledge = false;
        }
        match self.renderer {
            Renderer::Starting { restarted: false, .. } | Renderer::Ready { restarted: false } => {
                self.renderer = Renderer::Starting { since: now, restarted: true, waited: false };
                self.told = None;
                actions.push(Action::StartRenderer { entry: false });
            }
            Renderer::Starting { restarted: true, .. } | Renderer::Ready { restarted: true } => {
                self.renderer = Renderer::Off;
                // A theme's frame would stand still: the plain look draws.
                for output in self.outputs.iter_mut().filter(|output| output.look == Look::Theme) {
                    output.drawn = Some(placeholder_view());
                }
            }
            Renderer::Off | Renderer::NotYet => {}
        }
    }
}

/// After somebody else has drawn: the output needs a frame again, the
/// theme's if it showed the theme, else the plain look's.
fn redraw(output: &mut Output, renderer: Renderer) {
    output.flipping = false;
    // A frame that was on its way is shown again, and then answered: the
    // renderer waits for that.
    if std::mem::take(&mut output.acknowledge) {
        output.frame = Some(false);
    }
    match (output.look, renderer) {
        // What the renderer drew last is in its memory, whole.
        (Look::Theme, Renderer::Ready { .. }) => output.stale = true,
        _ => {
            output.frame = None;
            output.drawn = Some(placeholder_view());
        }
    }
}

/// A view that no real one equals.
fn placeholder_view() -> View {
    View { prompt: Some(placeholder()), messages: Vec::new() }
}

/// What a prompt asked on Plymouth's socket is known by.
fn plymouth_file(connection: u32) -> String {
    format!("plymouth:{connection}")
}

/// A view that no real one equals: what an output is taken to show after
/// somebody else has drawn on it.
fn placeholder() -> PromptView {
    PromptView {
        kind: Kind::Question,
        message: "\0".to_owned(),
        target: None,
        length: u32::MAX,
        echo: false,
        failed: u32::MAX,
        checking: false,
        caps_lock: false,
        layout: None,
        not_after: None,
        waiting: u32::MAX,
    }
}
