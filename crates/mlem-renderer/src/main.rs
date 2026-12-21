//! Mlem's renderer (docs/design/architecture.md): runs a theme in a
//! sandbox, and draws each output into a memory file that `mlemd` copies
//! to the screen.
//!
//! `mlemd` starts it with its socket at descriptor 3 and the bundle at 4
//! ([`mlem_core::renderer`]). It is a static program, started from an open
//! file, so that it keeps running across the switch to the real root.
//!
//! What it does, in order (docs/design/rendering.md, "Loading a theme"):
//! it waits for `Hello`, unpacks the theme and closes the sandbox around it
//! ([`sandbox`]), compiles the theme, waits for the outputs, sends `Ready`,
//! and then draws a frame whenever something changed and `mlemd` has shown
//! the last one of that output.
//!
//! From M5 on, an output shows one of three looks: the theme; the details
//! view, which Mlem draws in its place unless the theme draws it itself;
//! and the default theme, for a phase the theme leaves out
//! (docs/design/themes.md, "Phases"). The other two are compiled when they
//! are first needed.

#![forbid(unsafe_code)]

mod sandbox;

use std::collections::BTreeMap;
use std::fs::File;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use i_slint_common as _;
use mlem_core::config::{Loose, summary};
use mlem_core::locale::Locale;
use mlem_core::renderer::{
    self, BUNDLE_FD, FromRenderer, Hello, MAX_LEN, MAX_OUTPUTS, OsRelease, Output, SOCKET_FD, ToRenderer, VERSION, View,
};
use mlem_sys::channel::{self, Channel, Incoming};
use mlem_sys::shared::Shared;
use mlem_theme::{Before, Fonts, Frame, Monitor, Screen, Source, Theme, Windows, Xrgb};

/// How long `mlemd` may take to say hello.
const HELLO_WAIT: Duration = Duration::from_secs(5);

/// The shortest time between two frames of one output.
const FRAME: Duration = Duration::from_millis(16);

/// A line for the journal, on standard error, with its priority in front as
/// `mlemd`'s lines have it.
pub fn log(level: u8, text: &str) {
    eprintln!("<{level}>renderer: {text}");
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log(3, &e);
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let parent = std::os::unix::process::parent_id();
    mlem_sys::sandbox::die_with_parent(parent).map_err(|e| format!("cannot be tied to mlemd: {e}"))?;
    mlem_sys::sandbox::ignore_termination().map_err(|e| format!("signals: {e}"))?;
    let socket = Channel::inherited(SOCKET_FD).map_err(|e| format!("no socket: {e}"))?;
    let bundle = File::from(channel::take(BUNDLE_FD).map_err(|e| format!("no bundle: {e}"))?);
    let mut link = Link { socket, buffer: vec![0; MAX_LEN] };
    let deadline = Instant::now() + HELLO_WAIT;
    let hello = loop {
        match link.receive(Some(deadline.saturating_duration_since(Instant::now())))? {
            Some((ToRenderer::Hello(hello), _)) => break hello,
            Some(_) => return Err("mlemd spoke before it said hello".to_owned()),
            None if Instant::now() >= deadline => return Err("mlemd said no hello".to_owned()),
            None => {}
        }
    };
    if hello.version != VERSION {
        return Err(format!("mlemd speaks version {} of the messages, and this is version {VERSION}", hello.version));
    }
    let started = Instant::now();
    let unpacked = sandbox::enter(bundle, &hello.theme).map_err(|e| format!("no sandbox: {e}"))?;
    let language = Locale::from_name(&unpacked.language);
    let source = match &unpacked.folder {
        // What it extends is beside it, and nowhere else.
        Some(folder) => Source::at_among(folder, &[]).named(&hello.theme),
        None => {
            if hello.theme != mlem_core::config::theme::DEFAULT {
                let said =
                    format!("there is no theme {} in the bundle: the default theme takes its place", hello.theme);
                link.send(&FromRenderer::Problem(said));
            }
            Source::built_in()
        }
    }
    .speaking(&language);
    let (fonts, problems) = Theme::font_files(&source);
    link.problems(&problems);
    Fonts::new(fonts).install().map_err(|e| format!("the fonts: {e}"))?;
    let windows = Windows::install().map_err(|e| format!("no platform: {e}"))?;
    let theme = load(source, &hello, &language, &mut link)?;
    sandbox::allow_only().map_err(|e| format!("no list of system calls: {e}"))?;
    log(6, &format!("{} loaded in {} ms", theme.source().name(), started.elapsed().as_millis()));
    let (show_after, gpu_wait) = if hello.entry { (hello.show_after_ms, hello.gpu_wait_ms) } else { (0, 0) };
    let renderer = Renderer {
        link,
        windows,
        details: None,
        fallback: None,
        os: hello.os.clone(),
        language,
        theme,
        screens: Vec::new(),
        view: View::default(),
        show_after,
        gpu_wait,
        entry: hello.entry,
        entered: false,
        ready_at: None,
    };
    renderer.run()
}

/// The theme, or the built-in one if it is broken. Its problems go to mlemd.
fn load(source: Source, hello: &Hello, language: &Locale, link: &mut Link) -> Result<Theme, String> {
    let options: BTreeMap<_, _> = hello.options.iter().cloned().collect();
    let name = source.name().to_owned();
    match Theme::load(source, &options, hello.os.clone()) {
        Ok(theme) => Ok(theme),
        Err(problems) => {
            link.problems(&problems);
            link.send(&FromRenderer::Problem(format!("{name} is broken, the default theme takes its place")));
            Theme::load(Source::built_in().speaking(language), &BTreeMap::new(), hello.os.clone())
                .map_err(|problems| summary(&problems).unwrap_or_default())
        }
    }
}

/// The socket to `mlemd`.
struct Link {
    socket: Channel,
    buffer: Vec<u8>,
}

impl Link {
    /// The next message and its descriptors, waiting up to `timeout`.
    /// None if none came. The end of the connection is the end.
    fn receive(
        &mut self,
        timeout: Option<Duration>,
    ) -> Result<Option<(ToRenderer, Vec<std::os::fd::OwnedFd>)>, String> {
        match self.socket.receive(&mut self.buffer, timeout).map_err(|e| format!("the socket: {e}"))? {
            Incoming::Message(length, fds) => match renderer::decode(&self.buffer[..length]) {
                Ok(message) => Ok(Some((message, fds))),
                Err(e) => Err(format!("from mlemd: {e}")),
            },
            Incoming::Nothing => Ok(None),
            Incoming::Closed => Err("mlemd has gone".to_owned()),
        }
    }

    /// Nothing waits for this: a full socket only loses a message.
    fn send(&self, message: &FromRenderer) {
        if let Some(bytes) = renderer::encode(message)
            && let Err(e) = self.socket.send(&bytes, &[])
        {
            log(4, &format!("a message to mlemd is lost: {e}"));
        }
    }

    fn problems(&self, problems: &[mlem_core::config::Problem]) {
        for problem in problems {
            self.send(&FromRenderer::Problem(problem.to_string()));
        }
    }
}

/// What an output shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Look {
    Theme = 0,
    /// Mlem's details view, in the theme's place.
    Details = 1,
    /// The default theme, for a phase the theme does not draw.
    Fallback = 2,
}

/// One output: the theme on it, and the memory it is drawn into.
struct Drawing {
    id: u32,
    output: Output,
    /// The screens of each [`Look`], made when first shown. The theme's is
    /// always there.
    screens: [Option<Screen>; 3],
    look: Look,
    memory: Shared,
    /// `mlemd` has shown the last frame: the memory may be written.
    free: bool,
    /// The state changed since the last frame.
    changed: bool,
    last: Option<Instant>,
}

impl Drawing {
    /// The screen that is shown.
    fn screen(&mut self) -> &mut Screen {
        shown(&mut self.screens, self.look)
    }

    fn shown(&self) -> &Screen {
        self.screens[self.look as usize].as_ref().or(self.screens[0].as_ref()).expect("the theme's is always there")
    }
}

/// The screen of `look`, or the theme's if it has none.
fn shown(screens: &mut [Option<Screen>; 3], look: Look) -> &mut Screen {
    let [theme, details, fallback] = screens;
    let other = match look {
        Look::Theme => None,
        Look::Details => details.as_mut(),
        Look::Fallback => fallback.as_mut(),
    };
    other.or(theme.as_mut()).expect("the theme's screen is always there")
}

struct Renderer {
    link: Link,
    windows: Windows,
    /// The details view and the default theme, once they are needed.
    details: Option<Theme>,
    fallback: Option<Theme>,
    os: OsRelease,
    /// What the details view and the default theme speak too.
    language: Locale,
    theme: Theme,
    screens: Vec<Drawing>,
    view: View,
    show_after: u32,
    gpu_wait: u32,
    /// Whether the theme comes in with its entry.
    entry: bool,
    /// The entry has begun on some output. One that comes after, such as
    /// the real driver's in the place of `simpledrm`'s, shows the theme at
    /// once: it is the same screen, and the entry again would make the
    /// picture jump back to the bridge frame *(VM)*.
    entered: bool,
    /// When it said `Ready`.
    ready_at: Option<Instant>,
}

impl Renderer {
    fn run(mut self) -> Result<(), String> {
        loop {
            let timeout = self.next_frame().map(|at| at.saturating_duration_since(Instant::now()));
            if let Some((message, fds)) = self.link.receive(timeout)? {
                self.on(message, fds);
            }
            self.enter();
            self.draw();
        }
    }

    fn on(&mut self, message: ToRenderer, fds: Vec<std::os::fd::OwnedFd>) {
        match message {
            ToRenderer::Hello(_) => log(4, "mlemd said hello twice"),
            ToRenderer::Outputs(outputs) => self.outputs(outputs, fds),
            ToRenderer::State(view) => {
                let now = mlem_sys::clock::monotonic();
                for drawing in &mut self.screens {
                    for screen in drawing.screens.iter_mut().flatten() {
                        screen.update(&view, now);
                    }
                    drawing.changed = true;
                }
                self.view = view;
                self.relook();
            }
            ToRenderer::Shown { output } => {
                if let Some(drawing) = self.screens.iter_mut().find(|drawing| drawing.id == output) {
                    drawing.free = true;
                }
            }
            ToRenderer::Ping => self.link.send(&FromRenderer::Alive),
        }
    }

    /// A new set of outputs. Those that stay as they were keep their theme;
    /// the others get a new one, which enters from what their memory shows.
    fn outputs(&mut self, outputs: Vec<Output>, fds: Vec<std::os::fd::OwnedFd>) {
        if outputs.len() != fds.len() || outputs.len() > MAX_OUTPUTS {
            log(4, "the outputs came without their memory");
            return;
        }
        let mut old = std::mem::take(&mut self.screens);
        let now = mlem_sys::clock::monotonic();
        for (output, fd) in outputs.into_iter().zip(fds) {
            let memory = match Shared::open(fd) {
                Ok(memory) if memory.len() >= output.stride as usize * output.height as usize * 4 => memory,
                Ok(_) => {
                    log(4, &format!("output {}: its memory is too small", output.id));
                    continue;
                }
                Err(e) => {
                    log(4, &format!("output {}: {e}", output.id));
                    continue;
                }
            };
            if let Some(at) = old.iter().position(|drawing| drawing.output == output) {
                let mut drawing = old.swap_remove(at);
                drawing.memory = memory;
                self.screens.push(drawing);
                continue;
            }
            let monitor =
                Monitor { width: output.width, height: output.height, scale: output.scale, primary: output.primary };
            let frame = Frame::from_xrgb(output.width, output.height, memory.bytes(), output.stride as usize * 4);
            let before = Before { colour: output.bridge.colour, frame, picture: output.bridge.picture };
            match self.theme.show(&self.windows, monitor, before) {
                Ok(mut screen) => {
                    screen.update(&self.view, now);
                    if !self.entry || self.entered {
                        screen.skip_entry();
                    } else if self.enters_at(output.simple).is_some_and(|at| at <= Instant::now()) {
                        screen.enter();
                        self.entered = true;
                    }
                    let id = output.id;
                    self.screens.push(Drawing {
                        id,
                        output,
                        screens: [Some(screen), None, None],
                        look: Look::Theme,
                        memory,
                        free: true,
                        changed: true,
                        last: None,
                    });
                }
                Err(e) => log(4, &format!("output {}: {e}", output.id)),
            }
        }
        self.link.problems(&self.theme.problems());
        if self.ready_at.is_none() && !self.screens.is_empty() {
            self.ready_at = Some(Instant::now());
            self.link.send(&FromRenderer::Ready);
        }
        self.relook();
    }

    /// What the view says each output shows: the details view while Esc
    /// shows it, unless the theme draws it; the default theme for a phase
    /// the theme leaves out; else the theme.
    fn look(&self) -> Look {
        let file = self.theme.source().file();
        if self.view.details && !file.own_details {
            Look::Details
        } else if !file.phases.contains(&self.view.phase) {
            Look::Fallback
        } else {
            Look::Theme
        }
    }

    /// Shows the look the view asks for on every output, making its screen
    /// if it has none. Another look's next frame goes whole to the output.
    fn relook(&mut self) {
        let look = self.look();
        if look != Look::Theme && self.other(look).is_none() {
            return;
        }
        let now = mlem_sys::clock::monotonic();
        for at in 0..self.screens.len() {
            if self.screens[at].look == look {
                continue;
            }
            if look != Look::Theme && self.screens[at].screens[look as usize].is_none() {
                let drawing = &self.screens[at];
                let output = &drawing.output;
                let monitor = Monitor {
                    width: output.width,
                    height: output.height,
                    scale: output.scale,
                    primary: output.primary,
                };
                let frame =
                    Frame::from_xrgb(output.width, output.height, drawing.memory.bytes(), output.stride as usize * 4);
                let before = Before { colour: output.bridge.colour, frame, picture: output.bridge.picture };
                let theme = if look == Look::Details { &self.details } else { &self.fallback };
                let shown = theme.as_ref().expect("loaded above").show(&self.windows, monitor, before);
                match shown {
                    Ok(mut screen) => {
                        screen.update(&self.view, now);
                        screen.skip_entry();
                        self.screens[at].screens[look as usize] = Some(screen);
                    }
                    Err(e) => {
                        log(4, &format!("output {}: {e}", output.id));
                        continue;
                    }
                }
            }
            let drawing = &mut self.screens[at];
            drawing.look = look;
            // The theme comes back as it is after its entry: its fade
            // from the bridge frame would make the picture jump.
            let screen = drawing.screen();
            if !screen.has_entered() || screen.is_entering() {
                screen.skip_entry();
                self.entered = true;
            }
            screen.show_whole();
            drawing.changed = true;
        }
    }

    /// The details view's theme or the default theme, compiled the first
    /// time. None if it cannot be: the theme stays.
    fn other(&mut self, look: Look) -> Option<&Theme> {
        let (slot, source, options) = match look {
            Look::Theme => return Some(&self.theme),
            Look::Details => (&mut self.details, Source::details(), self.theme.details_options()),
            Look::Fallback => (&mut self.fallback, Source::built_in(), BTreeMap::<String, Loose>::new()),
        };
        if slot.is_none() {
            let started = Instant::now();
            let name = source.name().to_owned();
            match Theme::load(source.speaking(&self.language), &options, self.os.clone()) {
                Ok(theme) => {
                    log(6, &format!("{name} loaded in {} ms", started.elapsed().as_millis()));
                    self.link.problems(&theme.problems());
                    *slot = Some(theme);
                }
                Err(problems) => {
                    self.link.problems(&problems);
                    return None;
                }
            }
        }
        slot.as_ref()
    }

    /// When the entry begins: once the bridge frame has been seen for long
    /// enough (`splash.show_after`), and on `simpledrm` once the real
    /// driver has had its time (`display.gpu_wait`); at once for a prompt.
    /// None before `Ready`.
    fn enters_at(&self, simple: bool) -> Option<Instant> {
        let ready = self.ready_at?;
        if self.view.prompt.is_some() || self.look() != Look::Theme {
            return Some(ready);
        }
        let wait = if simple { self.show_after.max(self.gpu_wait) } else { self.show_after };
        Some(ready + Duration::from_millis(wait.into()))
    }

    fn enter(&mut self) {
        let now = Instant::now();
        let due: Vec<usize> = (0..self.screens.len())
            .filter(|&at| {
                let drawing = &self.screens[at];
                !drawing.shown().has_entered() && self.enters_at(drawing.output.simple).is_some_and(|at| at <= now)
            })
            .collect();
        for at in due {
            let drawing = &mut self.screens[at];
            drawing.screen().enter();
            drawing.changed = true;
            self.entered = true;
        }
    }

    /// When a frame is due: soon if something moves or changed, else when
    /// a question's time left changes. None: when a message comes.
    fn next_frame(&self) -> Option<Instant> {
        let mut next: Option<Instant> = None;
        let mut sooner = |at: Instant| next = Some(next.map_or(at, |next| next.min(at)));
        for drawing in self.screens.iter().filter(|drawing| !drawing.shown().has_entered()) {
            if let Some(at) = self.enters_at(drawing.output.simple) {
                sooner(at);
            }
        }
        for drawing in self.screens.iter().filter(|drawing| drawing.free && drawing.shown().has_entered()) {
            if drawing.changed || drawing.shown().is_moving() {
                sooner(drawing.last.map_or_else(Instant::now, |last| last + FRAME));
            }
        }
        if self.view.prompt.as_ref().is_some_and(|prompt| prompt.expires_at_ms.is_some()) {
            sooner(Instant::now() + Duration::from_secs(1));
        }
        next
    }

    fn draw(&mut self) {
        let now = mlem_sys::clock::monotonic();
        for drawing in &mut self.screens {
            drawing.screen().tick(now);
            let due = drawing.last.is_none_or(|last| last.elapsed() >= FRAME);
            if !drawing.free || !due || !drawing.shown().has_entered() {
                continue;
            }
            let stride = drawing.output.stride as usize;
            let screen = shown(&mut drawing.screens, drawing.look);
            let pixels: &mut [Xrgb] = mlem_theme::pixels::as_pixels(drawing.memory.bytes_mut());
            let Some(drawn) = screen.draw(pixels, stride) else {
                drawing.changed = false;
                continue;
            };
            drawing.changed = false;
            drawing.free = false;
            drawing.last = Some(Instant::now());
            let mut damage = drawn.damage;
            if damage.len() > renderer::MAX_RECTS {
                damage =
                    vec![renderer::Rect { x: 0, y: 0, width: drawing.output.width, height: drawing.output.height }];
            }
            self.link.send(&FromRenderer::Drawn { output: drawing.id, damage, entering: drawn.entering });
        }
    }
}
