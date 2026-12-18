//! Question 8 of docs/design/README.md, "What has to be tried first": how
//! long a renderer like `mlem-renderer` takes to its first frame when it is
//! started from the initramfs.
//!
//! A throwaway prototype, not the renderer. It does what the renderer does
//! before its first frame (docs/design/rendering.md, "Loading a theme" and
//! "Drawing a frame"): it gives Slint one font of its own, compiles a theme
//! with `slint_interpreter`, and draws it with the software renderer into
//! ordinary memory, which it writes to the file it is given. Showing the
//! frame is `mlemd`'s part, and the probe's (`tests/vm/probes`, "renderer").
//!
//! `mlem-vm-first-frame WIDTH HEIGHT FILE` prints a `fact` line with the
//! time since its start after each step.

use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::pin::pin;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll, Waker};
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use i_slint_common as _;
use slint::fontique_012::fontique::{
    Blob, Collection, CollectionOptions, FallbackKey, GenericFamily, Script, ScriptExt,
};
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType, TargetPixel,
};
use slint::platform::{Platform, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, PhysicalSize, PlatformError};

/// Inter, as Mrrp's own font. The design gives Mlem a smaller one of its own.
const FONT: &[u8] = include_bytes!("../fonts/Inter.ttf");

/// About as much as a passphrase screen has: a gradient, a panel with a
/// shadow, text in two sizes, a field and its dots.
const THEME: &str = r#"
export component Theme inherits Window {
    background: @linear-gradient(180deg, #1e1e2e 0%, #11111b 100%);
    Rectangle {
        width: 520px;
        height: 240px;
        border-radius: 16px;
        background: #313244;
        drop-shadow-blur: 24px;
        drop-shadow-color: #00000080;
        VerticalLayout {
            padding: 32px;
            spacing: 16px;
            Text { text: "Mlem"; font-size: 32px; font-weight: 700; color: #cdd6f4; horizontal-alignment: center; }
            Text { text: "Please enter the passphrase for root"; font-size: 16px; color: #bac2de; horizontal-alignment: center; }
            Rectangle {
                height: 48px;
                border-radius: 8px;
                border-width: 2px;
                border-color: #89b4fa;
                background: #1e1e2e;
                HorizontalLayout {
                    alignment: center;
                    spacing: 10px;
                    padding-top: 18px;
                    padding-bottom: 18px;
                    for _ in 6: Rectangle { width: 12px; border-radius: 6px; background: #cdd6f4; }
                }
            }
        }
    }
}
"#;

fn main() -> ExitCode {
    let start = Instant::now();
    match run(start) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            println!("fact first frame failed: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(start: Instant) -> Result<()> {
    let mark =
        |step: &str| println!("fact renderer {step}: {:.1} ms after its start", start.elapsed().as_secs_f64() * 1000.0);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [width, height, file] = args.as_slice() else { bail!("WIDTH HEIGHT FILE") };
    let (width, height): (u32, u32) = (width.parse()?, height.parse()?);
    mark("started");

    let mut fonts = Collection::new(CollectionOptions { shared: true, system_fonts: false });
    let own: Vec<_> = fonts.register_fonts(Blob::new(Arc::new(FONT)), None).iter().map(|(family, _)| *family).collect();
    for family in [GenericFamily::SansSerif, GenericFamily::SystemUi, GenericFamily::UiSansSerif] {
        fonts.append_generic_families(family, own.iter().copied());
    }
    for (script, _) in Script::all_samples() {
        fonts.append_fallbacks(FallbackKey::new(*script, None), own.iter().copied());
    }
    slint::fontique_012::set_shared_collection(fonts).map_err(|e| anyhow!("{e}"))?;
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(OneWindow(RefCell::new(Some(window.clone())))))
        .map_err(|e| anyhow!("{e}"))?;
    window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
    window.set_size(PhysicalSize::new(width, height));
    mark("has its font");

    let mut compiler = slint_interpreter::Compiler::new();
    compiler.set_edition((1, 19));
    let result = at_once(compiler.build_from_source(THEME.to_owned(), PathBuf::from("/theme/theme.slint")))
        .context("the compiler waits for something")?;
    for diagnostic in result.diagnostics() {
        println!("fact compiler said: {}", diagnostic.message());
    }
    let definition = result.component("Theme").context("the theme did not compile")?;
    mark("compiled the theme");

    let instance = definition.create().map_err(|e| anyhow!("{e}"))?;
    instance.show().map_err(|e| anyhow!("{e}"))?;
    mark("made the theme's instance");

    let mut pixels = vec![Xrgb(0); width as usize * height as usize];
    slint::platform::update_timers_and_animations();
    let drawn = window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, width as usize);
    });
    if !drawn {
        bail!("Slint had nothing to draw");
    }
    mark("drew the first frame");

    let bytes: Vec<u8> = pixels.iter().flat_map(|pixel| pixel.0.to_le_bytes()).collect();
    fs::write(file, bytes).with_context(|| format!("writing {file}"))?;
    mark("wrote it");
    Ok(())
}

/// The platform of one window, which is ours.
struct OneWindow(RefCell<Option<Rc<MinimalSoftwareWindow>>>);

impl Platform for OneWindow {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        match self.0.borrow_mut().take() {
            Some(window) => Ok(window),
            None => Err("a theme wants a second window".into()),
        }
    }
}

/// `XRGB8888`, as the screen takes it. Blending as in Mrrp's greeter
/// (`crates/mrrp-greeter/src/pixels.rs` there).
#[derive(Debug, Clone, Copy)]
struct Xrgb(u32);

impl TargetPixel for Xrgb {
    fn blend(&mut self, color: PremultipliedRgbaColor) {
        let rest = u32::from(u8::MAX - color.alpha);
        let scale = |pair: u32| {
            let product = pair * rest + 0x0080_0080;
            ((product + ((product >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff
        };
        let below = scale(self.0 & 0x00ff_00ff) | (scale((self.0 >> 8) & 0x00ff_00ff) << 8);
        let [blue, green, red, _] = below.to_le_bytes();
        *self = Self::from_rgb(
            red.saturating_add(color.red),
            green.saturating_add(color.green),
            blue.saturating_add(color.blue),
        );
    }

    fn from_rgb(red: u8, green: u8, blue: u8) -> Self {
        Self(u32::from_le_bytes([blue, green, red, 0]))
    }
}

/// The compiler is `async` for its file loader; with the theme in memory it
/// is done at the first poll.
fn at_once<T>(future: impl Future<Output = T>) -> Option<T> {
    match pin!(future).poll(&mut TaskContext::from_waker(Waker::noop())) {
        Poll::Ready(result) => Some(result),
        Poll::Pending => None,
    }
}
