//! The renderer, as `mlemd` sees it (docs/design/architecture.md): a
//! process started from an open file, a socket to it, and one memory file
//! for each output, which it draws into and `mlemd` copies to the screen.
//!
//! What it may do is in the state machine (mlem_core's `splash`): this
//! starts and stops it, carries its messages, and copies its frames. A
//! renderer that sends what it should not, or stops answering, is killed,
//! and the state machine hears that it has gone (docs/design/robustness.md).

use std::ffi::CStr;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::path::PathBuf;
use std::time::Duration;

use mlem_core::OutputId;
use mlem_core::config::{Config, Loose, Scale};
use mlem_core::renderer::{
    self, BridgeView, FromRenderer, Hello, MAX_LEN, MAX_OUTPUTS, MAX_RECTS, OsRelease, Phase, Rect, ToRenderer,
    VERSION, View,
};
use mlem_sys::Dir;
use mlem_sys::channel::{Channel, Incoming};
use mlem_sys::dir::Access;
use mlem_sys::kms::Canvas;
use mlem_sys::poller::Poller;
use mlem_sys::process::{self, Process};
use mlem_sys::shared::Shared;

use crate::log::{debug, error, info, warning};

/// Where packages put it (docs/development/packaging.md), beside `mlemd`.
pub const PROGRAM: &str = "/usr/lib/mlem/mlem-renderer";

/// The renderer beside `mlemd`'s own program: `/usr/lib/mlem` in the
/// initramfs and in a package, the run's folder in the test VM's real root.
fn program() -> PathBuf {
    let beside = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join("mlem-renderer")));
    beside.unwrap_or_else(|| PathBuf::from(PROGRAM))
}

/// How often a renderer that is ready is asked whether it is alive, and
/// how long it may take to say so.
const PING_EVERY: Duration = Duration::from_secs(1);
const ALIVE_WITHIN: Duration = Duration::from_secs(2);
/// How long it may take to load its theme. The plain look shows a prompt
/// long before this (mlem_core's `RENDERER_WAIT`).
const LOAD_WITHIN: Duration = Duration::from_secs(10);

/// The poller's numbers for the renderer's socket and process.
pub const SOCKET: u64 = 5;
pub const PROCESS: u64 = 6;

/// What the renderer said, for the state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heard {
    Ready,
    Drew {
        output: OutputId,
        entering: bool,
    },
    /// It has gone, or was killed: it is no more.
    Gone,
}

/// One output, as the renderer gets it: its memory, and what has to be copied.
struct Memory {
    id: OutputId,
    output: renderer::Output,
    shared: Shared,
    /// What the frame waiting to be shown changed.
    damage: Vec<Rect>,
    /// What the frame before it changed, which the buffer that is drawn
    /// next lacks too: there are two. None: all of it.
    previous: Option<Vec<Rect>>,
}

struct Running {
    process: Process,
    pid: u32,
    channel: Channel,
    ready: bool,
    started: Duration,
    /// When the next ping is due, and since when an answer is awaited.
    ping_at: Duration,
    waiting_since: Option<Duration>,
}

/// An output to tell the renderer about: its size, and the bridge frame on it.
pub struct NewOutput {
    pub id: OutputId,
    pub size: (u32, u32),
    /// `simpledrm`'s.
    pub simple: bool,
    pub bridge: BridgeView,
}

pub struct Renderer {
    /// The program, opened at the start: it is found again after the switch
    /// to the real root, which a path would not be.
    program: Option<File>,
    bundle: Option<File>,
    theme: String,
    options: Vec<(String, Loose)>,
    show_after_ms: u32,
    gpu_wait_ms: u32,
    scale: Scale,
    os: OsRelease,
    running: Option<Running>,
    memories: Vec<Memory>,
    /// Killed renderers, until they are reaped.
    zombies: Vec<Process>,
    buffer: Vec<u8>,
}

impl Renderer {
    /// The theme of `mlem.theme=` on the command line, else the settings'.
    /// None for the plain look: `plain`, or a renderer that cannot be started.
    /// Outside the boot, the theme comes in at once: there is no bridge
    /// frame to show alone, and no GPU to wait for.
    pub fn new(config: &Config, command_line: &str, bundle: Option<File>, dev: &Dir, phase: Phase) -> Option<Self> {
        let chosen = command_line.split_whitespace().filter_map(|word| word.strip_prefix("mlem.theme=")).next_back();
        let theme = chosen.unwrap_or(&config.splash.theme).to_owned();
        if theme == mlem_core::config::theme::PLAIN {
            info!("the plain look, as {} says", if chosen.is_some() { "the command line" } else { "mlem.toml" });
            return None;
        }
        // Without a bundle, the renderer gets an empty file, and shows the
        // built-in theme.
        let bundle = bundle.or_else(|| dev.file("null", Access::Read).ok());
        let path = program();
        let program = match File::open(&path) {
            Ok(program) => program,
            Err(e) => {
                warning!("no renderer at {}: {e}; the plain look stands in for the theme", path.display());
                return None;
            }
        };
        info!("theme {theme}");
        let os = ["/etc/os-release", "/usr/lib/os-release"]
            .iter()
            .find_map(|path| std::fs::read_to_string(path).ok())
            .map(|text| OsRelease::read(&text))
            .unwrap_or_default();
        Some(Self {
            program: Some(program),
            bundle,
            theme,
            options: config.theme_options.iter().map(|(name, value)| (name.clone(), value.clone())).collect(),
            show_after_ms: if phase == Phase::Boot { config.splash.show_after.saturating_mul(1000) } else { 0 },
            gpu_wait_ms: if phase == Phase::Boot { config.display.gpu_wait.saturating_mul(1000) } else { 0 },
            scale: config.display.scale,
            os,
            running: None,
            memories: Vec::new(),
            zombies: Vec::new(),
            buffer: vec![0; MAX_LEN],
        })
    }

    /// The theme's name, as the settings give it.
    pub fn theme(&self) -> &str {
        &self.theme
    }

    /// Starts it, with the outputs there are. Each gets a new memory file
    /// with the bridge frame in it, which the theme's entry starts from
    /// (docs/design/rendering.md, "Loading a theme").
    pub fn start(
        &mut self,
        entry: bool,
        outputs: Vec<NewOutput>,
        paint: &dyn Fn(&NewOutput, Canvas<'_>),
        poller: &Poller,
        now: Duration,
    ) -> io::Result<()> {
        self.stop(poller);
        let (Some(program), Some(bundle)) = (&self.program, &self.bundle) else {
            return Err(io::Error::other("there is no bundle to give it"));
        };
        let (ours, theirs) = Channel::pair()?;
        // As `mlemd`'s: systemd leaves a process whose name starts with `@`
        // alone when the initramfs ends (packaging/systemd/mlem.service).
        let name: &CStr = c"@mlem-renderer";
        let fds: [BorrowedFd<'_>; 2] = [theirs.as_fd(), bundle.as_fd()];
        let (pid, process) = process::spawn(program.as_fd(), &[name], &fds)?;
        drop(theirs);
        poller.add(&ours, SOCKET)?;
        poller.add(&process, PROCESS)?;
        info!("renderer {pid} started{}", if entry { "" } else { ", without the entry" });
        self.running = Some(Running {
            process,
            pid,
            channel: ours,
            ready: false,
            started: now,
            ping_at: now + PING_EVERY,
            waiting_since: None,
        });
        let hello = Hello {
            version: VERSION,
            theme: self.theme.clone(),
            options: self.options.clone(),
            show_after_ms: self.show_after_ms,
            entry,
            gpu_wait_ms: self.gpu_wait_ms,
            os: self.os.clone(),
        };
        self.send(&ToRenderer::Hello(hello), &[]);
        self.memories.clear();
        self.outputs(outputs, paint);
        Ok(())
    }

    /// Kills it, if it runs. The state machine is not told: it asked.
    pub fn stop(&mut self, poller: &Poller) {
        if let Some(running) = self.running.take() {
            let _ = poller.remove(&running.channel);
            let _ = poller.remove(&running.process);
            if let Err(e) = running.process.kill() {
                warning!("renderer {}: cannot kill it: {e}", running.pid);
            }
            self.zombies.push(running.process);
        }
        self.memories.clear();
    }

    /// The outputs there are now. One that is new, or of another size, gets
    /// a new memory file with the bridge frame in it.
    pub fn outputs(&mut self, outputs: Vec<NewOutput>, paint: &dyn Fn(&NewOutput, Canvas<'_>)) {
        if self.running.is_none() {
            return;
        }
        let mut kept = Vec::new();
        for new in outputs.into_iter().take(MAX_OUTPUTS) {
            let (width, height) = new.size;
            let scale = match self.scale {
                Scale::Auto => crate::plain::scale(height),
                Scale::Fixed(scale) => scale,
            };
            let output = renderer::Output {
                id: new.id.0,
                width,
                height,
                stride: width,
                scale,
                primary: kept.is_empty(),
                simple: new.simple,
                bridge: new.bridge,
            };
            if let Some(at) = self.memories.iter().position(|memory| memory.output == output) {
                kept.push(self.memories.swap_remove(at));
                continue;
            }
            let pitch = width as usize * 4;
            let mut shared = match Shared::create(c"mlem-output", pitch * height as usize) {
                Ok(shared) => shared,
                Err(e) => {
                    warning!("output {}: no memory for the renderer: {e}", new.id.0);
                    continue;
                }
            };
            paint(&new, Canvas { pixels: shared.bytes_mut(), width, height, pitch });
            kept.push(Memory { id: new.id, output, shared, damage: Vec::new(), previous: None });
        }
        self.memories = kept;
        let list = self.memories.iter().map(|memory| memory.output.clone()).collect();
        let fds: Vec<BorrowedFd<'_>> = self.memories.iter().map(|memory| memory.shared.as_fd()).collect();
        let bytes = renderer::encode(&ToRenderer::Outputs(list));
        if let (Some(running), Some(bytes)) = (&self.running, bytes)
            && let Err(e) = running.channel.send(&bytes, &fds)
        {
            warning!("renderer {}: the outputs cannot be sent: {e}", running.pid);
        }
    }

    pub fn tell(&self, view: View) {
        self.send(&ToRenderer::State(view), &[]);
    }

    pub fn shown(&self, output: OutputId) {
        self.send(&ToRenderer::Shown { output: output.0 }, &[]);
    }

    /// Nothing waits for this: a renderer that does not read is killed
    /// when it does not answer the ping.
    fn send(&self, message: &ToRenderer, fds: &[BorrowedFd<'_>]) {
        let Some(running) = &self.running else { return };
        match renderer::encode(message) {
            Some(bytes) => {
                if let Err(e) = running.channel.send(&bytes, fds) {
                    debug!("renderer {}: a message is lost: {e}", running.pid);
                }
            }
            None => error!("a message to the renderer is too long"),
        }
    }

    /// Its messages, after the poller said there are some.
    pub fn read(&mut self, poller: &Poller) -> Vec<Heard> {
        let mut heard = Vec::new();
        while let Some(running) = &mut self.running {
            let incoming = running.channel.try_receive(&mut self.buffer);
            let message = match incoming {
                Ok(Incoming::Message(length, fds)) if fds.is_empty() => renderer::decode(&self.buffer[..length]),
                Ok(Incoming::Message(..)) => {
                    self.fail("sent descriptors", poller, &mut heard);
                    break;
                }
                Ok(Incoming::Nothing) => break,
                Ok(Incoming::Closed) => {
                    self.fail("closed its socket", poller, &mut heard);
                    break;
                }
                Err(e) => {
                    self.fail(&format!("cannot be read: {e}"), poller, &mut heard);
                    break;
                }
            };
            match message {
                Ok(FromRenderer::Ready) if !running.ready => {
                    running.ready = true;
                    let after = mlem_sys::clock::monotonic().saturating_sub(running.started);
                    info!(
                        "renderer {}: {} is ready, {} ms after its start",
                        running.pid,
                        self.theme,
                        after.as_millis()
                    );
                    heard.push(Heard::Ready);
                }
                Ok(FromRenderer::Ready) => {}
                Ok(FromRenderer::Drawn { output, damage, entering }) => {
                    let Some(memory) = self.memories.iter_mut().find(|memory| memory.id.0 == output) else {
                        // An output that has just gone.
                        continue;
                    };
                    if !running.ready || damage.len() > MAX_RECTS {
                        self.fail("drew what it should not", poller, &mut heard);
                        break;
                    }
                    let (width, height) = (memory.output.width, memory.output.height);
                    memory.damage.extend(damage.into_iter().filter_map(|rect| rect.clipped(width, height)));
                    heard.push(Heard::Drew { output: memory.id, entering });
                }
                Ok(FromRenderer::Problem(text)) => warning!("theme {}: {text}", self.theme),
                Ok(FromRenderer::Alive) => running.waiting_since = None,
                Err(e) => {
                    self.fail(&format!("sent a {e}"), poller, &mut heard);
                    break;
                }
            }
        }
        heard
    }

    /// The process has ended, the poller says.
    pub fn ended(&mut self, poller: &Poller) -> Vec<Heard> {
        let mut heard = Vec::new();
        if let Some(running) = &self.running
            && running.process.reap().unwrap_or(true)
        {
            let pid = running.pid;
            let _ = poller.remove(&running.channel);
            let _ = poller.remove(&running.process);
            self.running = None;
            self.memories.clear();
            warning!("renderer {pid} has ended");
            heard.push(Heard::Gone);
        }
        heard
    }

    /// Kills it, and says so.
    fn fail(&mut self, why: &str, poller: &Poller, heard: &mut Vec<Heard>) {
        if let Some(running) = &self.running {
            warning!("renderer {} {why}: it is killed", running.pid);
        }
        self.stop(poller);
        heard.push(Heard::Gone);
    }

    /// Pings, and kills a renderer that does not answer in time.
    pub fn check(&mut self, now: Duration, poller: &Poller) -> Vec<Heard> {
        self.zombies.retain(|zombie| !zombie.reap().unwrap_or(true));
        let mut heard = Vec::new();
        let Some(running) = &mut self.running else { return heard };
        if !running.ready {
            if running.started + LOAD_WITHIN <= now {
                self.fail(&format!("has not loaded its theme after {} s", LOAD_WITHIN.as_secs()), poller, &mut heard);
            }
            return heard;
        }
        if running.waiting_since.is_some_and(|since| since + ALIVE_WITHIN <= now) {
            self.fail(&format!("has not answered for {} s", ALIVE_WITHIN.as_secs()), poller, &mut heard);
            return heard;
        }
        if running.ping_at <= now {
            running.ping_at = now + PING_EVERY;
            running.waiting_since.get_or_insert(now);
            self.send(&ToRenderer::Ping, &[]);
        }
        heard
    }

    pub fn next_deadline(&self) -> Option<Duration> {
        let running = self.running.as_ref()?;
        if !running.ready {
            return Some(running.started + LOAD_WITHIN);
        }
        let alive = running.waiting_since.map(|since| since + ALIVE_WITHIN);
        Some(alive.map_or(running.ping_at, |alive| alive.min(running.ping_at)))
    }

    /// Whether the output has a memory file, which the renderer draws into.
    pub fn has(&self, output: OutputId) -> bool {
        self.memories.iter().any(|memory| memory.id == output)
    }

    /// The renderer's last frame of the output, as `XRGB8888` rows of
    /// `width` pixels: for the handoff record.
    pub fn frame(&self, output: OutputId) -> Option<&[u8]> {
        self.memories.iter().find(|memory| memory.id == output).map(|memory| memory.shared.bytes())
    }

    /// Copies the renderer's frame of the output into `canvas`: all of it,
    /// or what changed since the buffer was last drawn. False if the output
    /// has no memory.
    pub fn copy(&mut self, output: OutputId, whole: bool, canvas: Canvas<'_>) -> bool {
        let Canvas { pixels, width: canvas_width, height: canvas_height, pitch: canvas_pitch } = canvas;
        let Some(memory) = self.memories.iter_mut().find(|memory| memory.id == output) else { return false };
        let (width, height) = (memory.output.width, memory.output.height);
        let damage = std::mem::take(&mut memory.damage);
        let all = Rect { x: 0, y: 0, width, height };
        let rects: Vec<Rect> = match (&memory.previous, whole) {
            (Some(previous), false) => damage.iter().chain(previous).copied().collect(),
            _ => vec![all],
        };
        let pitch = memory.output.stride as usize * 4;
        let source = memory.shared.bytes();
        for rect in rects.iter().filter_map(|rect| rect.clipped(width.min(canvas_width), height.min(canvas_height))) {
            let (x, length) = (rect.x as usize * 4, rect.width as usize * 4);
            for y in rect.y as usize..(rect.y + rect.height) as usize {
                let from = &source[y * pitch + x..][..length];
                pixels[y * canvas_pitch + x..][..length].copy_from_slice(from);
            }
        }
        memory.previous = if whole { None } else { Some(damage) };
        true
    }
}
