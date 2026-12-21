//! The renderer as `mlemd` starts it: from its file, with its socket and
//! the bundle, in its sandbox. Without root it makes a user namespace of
//! its own, which most systems allow. Ubuntu, since 24.04, allows it only
//! with `kernel.apparmor_restrict_unprivileged_userns=0`, as CI sets.

use std::fs::File;
use std::os::fd::AsFd;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use mlem_core::bundle;
use mlem_core::plain::TEXT;
use mlem_core::renderer::{
    self, BridgeView, FromRenderer, Hello, OsRelease, Output, Prompt, PromptKind, ToRenderer, VERSION, View,
};
use mlem_sys::channel::{Channel, Incoming};
use mlem_sys::shared::Shared;

const WIDTH: u32 = 640;
const HEIGHT: u32 = 400;

struct Mlemd {
    socket: Channel,
    process: mlem_sys::process::Process,
}

impl Mlemd {
    fn start(bundle: &[u8], theme: &str) -> Self {
        // The tests run side by side: each its own file.
        static STARTED: AtomicUsize = AtomicUsize::new(0);
        let n = STARTED.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("mlem-renderer-bundle-{}-{n}-{theme}", std::process::id()));
        std::fs::write(&path, bundle).unwrap();
        let bundle = File::open(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let program = File::open(env!("CARGO_BIN_EXE_mlem-renderer")).unwrap();
        let (socket, theirs) = Channel::pair().unwrap();
        let (_, process) =
            mlem_sys::process::spawn(program.as_fd(), &[c"mlem-renderer"], &[theirs.as_fd(), bundle.as_fd()]).unwrap();
        let mlemd = Self { socket, process };
        mlemd.send(&ToRenderer::Hello(Hello {
            version: VERSION,
            theme: theme.into(),
            options: Vec::new(),
            show_after_ms: 0,
            entry: true,
            gpu_wait_ms: 0,
            os: OsRelease::default(),
        }));
        mlemd
    }

    fn send(&self, message: &ToRenderer) {
        self.socket.send(&renderer::encode(message).unwrap(), &[]).unwrap();
    }

    fn outputs(&self, memory: &Shared) {
        self.outputs_of(&[(7, memory)]);
    }

    /// Outputs of the same size, each with its memory.
    fn outputs_of(&self, outputs: &[(u32, &Shared)]) {
        let list = outputs
            .iter()
            .map(|(id, _)| Output {
                id: *id,
                width: WIDTH,
                height: HEIGHT,
                stride: WIDTH,
                scale: 1.0,
                primary: *id == 7,
                simple: false,
                bridge: BridgeView { colour: [0, 0, 0], picture: None },
            })
            .collect();
        let fds: Vec<_> = outputs.iter().map(|(_, memory)| memory.as_fd()).collect();
        self.socket.send(&renderer::encode(&ToRenderer::Outputs(list)).unwrap(), &fds).unwrap();
    }

    /// The next message, within five seconds.
    fn next(&self) -> FromRenderer {
        self.within(Duration::from_secs(5)).expect("the renderer said nothing")
    }

    fn within(&self, time: Duration) -> Option<FromRenderer> {
        let mut buffer = vec![0; renderer::MAX_LEN];
        match self.socket.receive(&mut buffer, Some(time)).unwrap() {
            Incoming::Message(length, _) => Some(renderer::decode(&buffer[..length]).unwrap()),
            Incoming::Nothing => None,
            Incoming::Closed => panic!("the renderer has gone"),
        }
    }

    /// The next message that is not a problem of the theme's.
    fn next_but_problems(&self) -> FromRenderer {
        loop {
            match self.next() {
                FromRenderer::Problem(problem) => eprintln!("problem: {problem}"),
                message => return message,
            }
        }
    }
}

impl Drop for Mlemd {
    fn drop(&mut self) {
        let _ = self.process.kill();
    }
}

fn prompt() -> View {
    View {
        prompt: Some(Prompt {
            kind: PromptKind::Passphrase,
            message: "Please enter passphrase for disk root:".into(),
            target: "root".into(),
            length: 3,
            shown: String::new(),
            failed: 0,
            checking: false,
            caps_lock: false,
            layout: String::new(),
            expires_at_ms: None,
            waiting: 0,
        }),
        ..View::default()
    }
}

fn text_pixels(memory: &Shared) -> usize {
    let [red, green, blue] = [TEXT.0, TEXT.1, TEXT.2];
    memory.bytes().as_chunks::<4>().0.iter().filter(|pixel| **pixel == [blue, green, red, 0]).count()
}

/// Shows every frame until the entry is over and nothing more comes.
/// Returns how many there were.
fn settle(mlemd: &Mlemd) -> usize {
    let deadline = Instant::now() + Duration::from_secs(5);
    let (mut frames, mut entered) = (0, false);
    while Instant::now() < deadline {
        match mlemd.within(Duration::from_millis(300)) {
            Some(FromRenderer::Drawn { output: 7, entering, .. }) => {
                frames += 1;
                entered |= !entering;
                mlemd.send(&ToRenderer::Shown { output: 7 });
            }
            Some(FromRenderer::Alive | FromRenderer::Problem(_)) => {}
            None if entered => return frames,
            other => panic!("{other:?} after {frames} frames"),
        }
    }
    panic!("still entering after {frames} frames")
}

#[test]
fn draws_the_built_in_theme_into_shared_memory() {
    let mlemd = Mlemd::start(&bundle::write(&[]), "default");
    let memory = Shared::create(c"mlem-test-output", (WIDTH * HEIGHT * 4) as usize).unwrap();
    mlemd.outputs(&memory);
    assert_eq!(mlemd.next_but_problems(), FromRenderer::Ready);
    mlemd.send(&ToRenderer::State(prompt()));
    mlemd.send(&ToRenderer::Ping);
    let frames = settle(&mlemd);
    assert!(frames > 3, "the fade takes several frames: {frames}");
    assert!(text_pixels(&memory) > 40, "the prompt is there");
    // It answers while it draws.
    mlemd.send(&ToRenderer::Ping);
    loop {
        match mlemd.next_but_problems() {
            FromRenderer::Alive => break,
            FromRenderer::Drawn { .. } => mlemd.send(&ToRenderer::Shown { output: 7 }),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn an_output_that_comes_after_the_entry_shows_the_theme_at_once() {
    let mlemd = Mlemd::start(&bundle::write(&[]), "default");
    let first = Shared::create(c"mlem-test-output", (WIDTH * HEIGHT * 4) as usize).unwrap();
    mlemd.outputs(&first);
    assert_eq!(mlemd.next_but_problems(), FromRenderer::Ready);
    mlemd.send(&ToRenderer::State(prompt()));
    settle(&mlemd);
    // The real driver's output, as in late-gpu: the same screen.
    let second = Shared::create(c"mlem-test-output", (WIDTH * HEIGHT * 4) as usize).unwrap();
    mlemd.outputs_of(&[(7, &first), (8, &second)]);
    loop {
        match mlemd.next_but_problems() {
            FromRenderer::Drawn { output: 8, entering, .. } => {
                assert!(!entering, "no entry again");
                break;
            }
            FromRenderer::Drawn { output, .. } => mlemd.send(&ToRenderer::Shown { output }),
            FromRenderer::Alive => {}
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(text_pixels(&second), text_pixels(&first), "its first frame is the whole prompt");
}

#[test]
fn a_theme_from_the_bundle_is_unpacked_and_drawn() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../themes/minimal");
    let files: Vec<(String, Vec<u8>)> = ["theme.toml", "theme.slint"]
        .iter()
        .map(|name| (format!("themes/minimal/{name}"), std::fs::read(format!("{folder}/{name}")).unwrap()))
        .collect();
    let entries: Vec<(&str, &[u8])> = files.iter().map(|(name, data)| (name.as_str(), data.as_slice())).collect();
    let mlemd = Mlemd::start(&bundle::write(&entries), "minimal");
    let memory = Shared::create(c"mlem-test-output", (WIDTH * HEIGHT * 4) as usize).unwrap();
    mlemd.outputs(&memory);
    assert_eq!(mlemd.next_but_problems(), FromRenderer::Ready);
    mlemd.send(&ToRenderer::State(prompt()));
    settle(&mlemd);
    assert!(text_pixels(&memory) > 20, "the prompt is there");
    // Minimal's own background: no fallback to the default theme.
    let background = memory.bytes().as_chunks::<4>().0.iter().filter(|pixel| **pixel == [0x18, 0x10, 0x10, 0]).count();
    assert!(background > (WIDTH * HEIGHT / 2) as usize);
}

#[test]
fn the_theme_speaks_the_bundle_s_language() {
    let splash = concat!(
        "export component Splash inherits Window {\n",
        "    Rectangle { y: 0; height: 50px; background: @tr(\"Hello\") == \"Bonjour\" ? #ff0000 : #0000ff; }\n",
        "    Rectangle { y: 50px; height: 50px; background: @tr(\"Restarting\") == \"Redémarrage\" ? #00ff00 : #0000ff; }\n",
        "}\n",
    );
    let entries: [(&str, &[u8]); 3] = [
        ("themes/words/theme.slint", splash.as_bytes()),
        ("themes/words/lang/fr.po", b"msgid \"Hello\"\nmsgstr \"Bonjour\"\n"),
        (bundle::names::LANGUAGE, b"fr_FR.UTF-8"),
    ];
    let mlemd = Mlemd::start(&bundle::write(&entries), "words");
    let memory = Shared::create(c"mlem-test-output", (WIDTH * HEIGHT * 4) as usize).unwrap();
    mlemd.outputs(&memory);
    assert_eq!(mlemd.next_but_problems(), FromRenderer::Ready);
    mlemd.send(&ToRenderer::State(prompt()));
    settle(&mlemd);
    let count = |colour: [u8; 4]| memory.bytes().as_chunks::<4>().0.iter().filter(|pixel| **pixel == colour).count();
    // Its own translation, and Mlem's; nothing that stayed in English.
    assert!(count([0, 0, 0xff, 0]) > 0 && count([0, 0xff, 0, 0]) > 0);
    assert_eq!(count([0xff, 0, 0, 0]), 0);
}

#[test]
fn a_broken_theme_gives_way_to_the_default_one() {
    let entries: [(&str, &[u8]); 1] = [("themes/broken/theme.slint", b"export component Splash inherits Window {")];
    let mlemd = Mlemd::start(&bundle::write(&entries), "broken");
    let memory = Shared::create(c"mlem-test-output", (WIDTH * HEIGHT * 4) as usize).unwrap();
    mlemd.outputs(&memory);
    let mut problems = Vec::new();
    loop {
        match mlemd.next() {
            FromRenderer::Problem(problem) => problems.push(problem),
            FromRenderer::Ready => break,
            other => panic!("{other:?}"),
        }
    }
    assert!(problems.iter().any(|problem| problem.contains("theme.slint:1:")), "{problems:#?}");
    assert!(problems.iter().any(|problem| problem.contains("the default theme takes its place")), "{problems:#?}");
    mlemd.send(&ToRenderer::State(prompt()));
    settle(&mlemd);
    assert!(text_pixels(&memory) > 40, "the prompt is there");
}
