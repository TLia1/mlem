//! Loads a theme and shows Mlem's state in it (docs/design/themes.md).
//!
//! The renderer, `mlem-preview` and `mlem check` all do it with this, so
//! they agree about what a theme is and what it looks like. Mrrp's
//! `mrrp-theme` is its model: what they share is copied, not depended on
//! (docs/development/milestones.md, M4).

#![forbid(unsafe_code)]

mod fonts;
mod images;
mod options;
pub mod pixels;
mod source;
mod view;
mod window;
mod words;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use mlem_core::config::theme::{FADE_MS, FONTS_KEY, Recipe, THEME_FILE, Transition, matches};
use mlem_core::config::{Loose, Problem, Severity};
use mlem_core::renderer::{OsRelease, Rect, View};
use slint::platform::software_renderer::MinimalSoftwareWindow;
use slint::{ModelRc, PlatformError, VecModel};
use slint_interpreter::{ComponentDefinition, ComponentHandle, ComponentInstance, Value};

pub use fonts::Fonts;
pub use images::Images;
pub use options::Described;
pub use pixels::{Frame, Xrgb};
pub use source::{COMPONENT, DETAILS_NAME, Layer, Source, installed};
pub use window::Windows;
pub use words::{Words, files_for};

use options::Refused;

/// The global that every theme reads.
const GLOBAL: &str = "Mlem";

/// Where the options that `mlem.toml` gives are said to be.
const CONFIG: &str = "mlem.toml";

/// The options of the details view that Mlem draws (`ui/details.slint`):
/// a theme may set them without having them.
pub const DETAILS_OPTIONS: [&str; 3] = ["details-background", "details-text", "details-accent"];

/// A theme, ready to be shown on any number of outputs.
pub struct Theme {
    source: Source,
    definition: ComponentDefinition,
    /// What is set, by `mlem.toml` or by the theme's own file.
    options: BTreeMap<String, Loose>,
    /// Those of them that `mlem.toml` sets.
    given: BTreeMap<String, Loose>,
    images: Rc<RefCell<Images>>,
    os: OsRelease,
    problems: RefCell<Vec<Problem>>,
}

/// Where a theme is shown: the size in pixels, how many of them are one of
/// the theme's own, and whether the prompt is there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Monitor {
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub primary: bool,
}

/// What the output shows before the theme: the bridge frame, or the plain
/// look after a renderer that failed.
#[derive(Debug, Clone)]
pub struct Before {
    pub colour: [u8; 3],
    pub frame: Frame,
    /// Where the bridge frame's picture is, in pixels.
    pub picture: Option<Rect>,
}

/// What a frame changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drawn {
    pub damage: Vec<Rect>,
    /// It belongs to the entry, which assumes the bridge frame before it.
    pub entering: bool,
}

impl Theme {
    /// Compiles a theme. `given` are the options from `mlem.toml`. If it is
    /// broken, the first of the problems says why.
    pub fn load(source: Source, given: &BTreeMap<String, Loose>, os: OsRelease) -> Result<Self, Vec<Problem>> {
        let (definition, warnings) = source.compile()?;
        let mut options = source.file().defaults.clone();
        options.extend(given.iter().map(|(name, value)| (name.clone(), value.clone())));
        let problems = source.problems().into_iter().chain(warnings).collect();
        Ok(Self {
            source,
            definition,
            options,
            given: given.clone(),
            images: Rc::default(),
            os,
            problems: RefCell::new(problems),
        })
    }

    /// The theme that is part of the program, with nothing set.
    pub fn built_in() -> Result<Self, Vec<Problem>> {
        Self::load(Source::built_in(), &BTreeMap::new(), OsRelease::default())
    }

    pub fn source(&self) -> &Source {
        &self.source
    }

    /// What it sets of [`DETAILS_OPTIONS`], for the details view.
    pub fn details_options(&self) -> BTreeMap<String, Loose> {
        let wanted = |name: &&String| DETAILS_OPTIONS.contains(&name.as_str());
        self.options
            .iter()
            .filter(|(name, _)| wanted(name))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect()
    }

    /// What is wrong with it. Which options do not fit is only known when it
    /// has been shown.
    pub fn problems(&self) -> Vec<Problem> {
        self.problems.borrow().clone()
    }

    /// The contents of the fonts it names, for [`Fonts::new`].
    pub fn font_files(source: &Source) -> (Vec<Vec<u8>>, Vec<Problem>) {
        let mut files = Vec::new();
        let mut problems = Vec::new();
        let layer = source.file().layer_of(FONTS_KEY);
        for name in &source.file().fonts {
            match source.read(layer, name) {
                Ok(data) => files.push(data),
                Err(e) => problems.push(Problem {
                    file: source.path_in(layer, THEME_FILE),
                    place: None,
                    severity: Severity::Error,
                    message: format!("fonts.files: {name}: {e}"),
                }),
            }
        }
        (files, problems)
    }

    /// Shows the theme on an output that shows `before` now. Nothing of it is
    /// drawn before [`Screen::enter`].
    pub fn show(&self, windows: &Windows, monitor: Monitor, before: Before) -> Result<Screen, PlatformError> {
        let (window, instance) = self.create(windows, monitor)?;
        let set = |name, value| instance.set_global_property(GLOBAL, name, value).expect("the interface has this");
        let scale = monitor.scale;
        let logical = |rect: Rect| [rect.x, rect.y, rect.width, rect.height].map(|n| n as f32 / scale);
        let picture = before.picture.and_then(|rect| Some((before.frame.crop(rect)?, logical(rect))));
        let (image, rect) = picture.map_or((None, [0.0; 4]), |(image, rect)| (Some(image), rect));
        set("bridge", view::bridge(before.colour, image, rect));
        let (width, height) = (monitor.width as f32 / scale, monitor.height as f32 / scale);
        set("monitor", view::monitor(width, height, scale, monitor.primary));
        set("os", view::os(&self.os));
        instance.show()?;
        let entry = match self.source.file().entry_transition {
            Transition::Fade(0) => Entry::Waiting(Plan::Own(Duration::ZERO)),
            Transition::Fade(ms) => {
                Entry::Waiting(Plan::Fade(Box::new(before.frame), Duration::from_millis(ms.into())))
            }
            Transition::Own => Entry::Waiting(Plan::Own(Duration::from_millis(FADE_MS.into()))),
        };
        let shown = None;
        let frame = Frame::new(monitor.width, monitor.height);
        let words = self.source.words();
        Ok(Screen { window, instance, windows: windows.clone(), monitor, frame, entry, shown, whole: false, words })
    }

    /// Every option it has, with what it is set to.
    pub fn options(&self, windows: &Windows) -> Result<Vec<Described>, PlatformError> {
        let monitor = Monitor { width: 1920, height: 1080, scale: 1.0, primary: true };
        let (_, instance) = self.create(windows, monitor)?;
        let mut described = options::describe(&self.definition, &instance);
        // What has been made of a picture does not say where it was.
        for option in &mut described {
            if let Some(Loose::Text(text)) = self.options.get(&option.name)
                && option.value == "\"\""
            {
                option.value = mlem_core::config::quoted(text);
            }
        }
        Ok(described)
    }

    /// Creates it with its options. Nothing has been drawn yet, so nobody
    /// sees what they were before.
    fn create(
        &self,
        windows: &Windows,
        monitor: Monitor,
    ) -> Result<(Rc<MinimalSoftwareWindow>, ComponentInstance), PlatformError> {
        let window = windows.prepare(monitor);
        let instance = self.definition.create()?;
        let mut images = self.images.borrow_mut();
        let file = self.source.file();
        // Without those that do not fit.
        let mut used = self.options.clone();
        let has = |name: &str| self.definition.properties().any(|(property, _)| property == name);
        for (name, value) in &self.options {
            // Meant for the details view, which this theme leaves to Mlem.
            if DETAILS_OPTIONS.contains(&name.as_str()) && !has(name) {
                used.remove(name);
                continue;
            }
            // It is made from another one, and that may say so.
            let recipe = file.images.get(name).filter(|recipe| recipe.from.is_none());
            let mut fits = |value: &Loose, from_config: bool| {
                // `mlem.toml`'s files are the theme's own; those of
                // `[defaults]` in the folder of the layer that sets them.
                let layer = if from_config { 0 } else { file.layer_of(&format!("defaults.{name}")) };
                let recipe = recipe.map(|recipe| (recipe, monitor));
                let mut load = |path: &str| images.file(&self.source, layer, path, recipe);
                let refused = match options::set((&self.definition, &instance), name, value, &mut load) {
                    Ok(()) => return true,
                    Err(Refused::Unknown(why) | Refused::Wrong(why)) => why,
                };
                let (file, message) = if from_config {
                    (PathBuf::from(CONFIG), format!("theme_options.{name}: {refused}"))
                } else {
                    (self.source.path(THEME_FILE), format!("defaults.{name}: {refused}"))
                };
                self.report(Problem { file, place: None, severity: Severity::Error, message });
                false
            };
            let from_config = self.given.get(name) == Some(value);
            if fits(value, from_config) {
                continue;
            }
            // What it is if `mlem.toml` says nothing.
            let default = file.defaults.get(name).filter(|default| *default != value);
            match default.filter(|default| fits(default, false)) {
                Some(default) => used.insert(name.clone(), default.clone()),
                None => used.remove(name),
            };
        }
        for (name, recipe) in &file.images {
            let from = recipe.from.as_ref().unwrap_or(name);
            let layer = match used.get(from) {
                Some(value) if self.given.get(from) == Some(value) => 0,
                _ => file.layer_of(&format!("defaults.{from}")),
            };
            let path = match used.get(from) {
                // Done above.
                Some(_) if recipe.from.is_none() => continue,
                Some(Loose::Text(path)) if path.is_empty() => continue,
                Some(Loose::Text(path)) => path.clone(),
                _ => {
                    self.report(self.about(format!("images.{name}: {from} names no picture of the theme's")));
                    continue;
                }
            };
            match images.file(&self.source, layer, &path, Some((recipe, monitor))) {
                Ok(image) => {
                    if instance.set_property(name, Value::Image(image)).is_err() {
                        self.report(self.about(format!("images.{name}: the theme has no such picture")));
                    }
                }
                Err(e) => self.report(self.about(format!("images.{name}: {e}"))),
            }
        }
        for (name, sequence) in &file.sequences {
            let folder = sequence.files.rsplit_once('/').map_or("", |(folder, _)| folder);
            let layer = file.layer_of(&format!("sequences.{name}"));
            let names: Vec<String> =
                self.source.list(layer, folder).into_iter().filter(|file| matches(&sequence.files, file)).collect();
            if names.is_empty() {
                self.report(self.about(format!("sequences.{name}: no file is {}", sequence.files)));
                continue;
            }
            let recipe = Recipe { size: sequence.size, ..Recipe::default() };
            let mut frames = Vec::new();
            for file in &names {
                match images.file(&self.source, layer, file, Some((&recipe, monitor))) {
                    Ok(image) => frames.push(Value::Image(image)),
                    Err(e) => self.report(self.about(format!("sequences.{name}: {e}"))),
                }
            }
            let value = Value::Struct(
                [
                    ("images", Value::Model(ModelRc::new(VecModel::from(frames)))),
                    ("fps", Value::Number(f64::from(sequence.fps))),
                    ("looping", Value::Bool(sequence.looping)),
                ]
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value))
                .collect(),
            );
            if instance.set_property(name, value).is_err() {
                let message = format!("sequences.{name}: the theme has no property <Frames> {name}");
                self.report(self.about(message));
            }
        }
        images.settle();
        Ok((window, instance))
    }

    fn about(&self, message: String) -> Problem {
        Problem { file: self.source.path(THEME_FILE), place: None, severity: Severity::Error, message }
    }

    /// Once, however many outputs there are.
    fn report(&self, problem: Problem) {
        let mut problems = self.problems.borrow_mut();
        if !problems.contains(&problem) {
            problems.push(problem);
        }
    }
}

impl fmt::Debug for Theme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Theme").field("name", &self.source.name()).finish()
    }
}

/// How the theme comes in.
enum Plan {
    /// Mixed with what was there before, for so long.
    Fade(Box<Frame>, Duration),
    /// The theme does it itself, and its frames belong to the entry for so long.
    Own(Duration),
}

enum Entry {
    /// The output still shows what it showed before.
    Waiting(Plan),
    /// Since that time of the windows' clock.
    Going(Plan, Duration),
    Done,
}

/// A theme on one output.
pub struct Screen {
    window: Rc<MinimalSoftwareWindow>,
    instance: ComponentInstance,
    windows: Windows,
    monitor: Monitor,
    /// The theme's own pixels. Slint draws only what changed in them.
    frame: Frame,
    entry: Entry,
    /// What it shows, and the prompt as it was set.
    shown: Option<(View, Value)>,
    /// Its next frame is copied whole: another screen was shown meanwhile.
    whole: bool,
    /// For what systemd-cryptsetup and others say.
    words: Rc<Words>,
}

impl Screen {
    pub fn monitor(&self) -> Monitor {
        self.monitor
    }

    /// Shows `view`, by changing only what is different. `now` is
    /// `CLOCK_MONOTONIC`, for the time until a question expires.
    pub fn update(&mut self, view: &View, now: Duration) {
        let words = self.words.clone();
        let view = words.view(view);
        for (name, value) in view::changes(&view, self.shown.as_ref(), now) {
            self.instance.set_global_property(GLOBAL, name, value).expect("the interface has this property");
        }
        let prompt = view::prompt(view.prompt.as_ref(), now);
        self.shown = Some((view.into_owned(), prompt));
    }

    /// The time until a question expires goes on. A theme that shows it is
    /// drawn again.
    pub fn tick(&mut self, now: Duration) {
        let Some((view, before)) = &self.shown else { return };
        if view.prompt.as_ref().is_some_and(|prompt| prompt.expires_at_ms.is_some()) {
            let prompt = view::prompt(view.prompt.as_ref(), now);
            if prompt != *before {
                self.instance.set_global_property(GLOBAL, "prompt", prompt.clone()).expect("the interface has this");
                self.shown.as_mut().expect("shown").1 = prompt;
            }
        }
    }

    /// Begins the entry: from now on, frames are drawn, and the clock runs.
    pub fn enter(&mut self) {
        self.windows.go();
        let now = self.windows.now();
        let entry = std::mem::replace(&mut self.entry, Entry::Done);
        self.entry = match entry {
            Entry::Waiting(plan) => Entry::Going(plan, now),
            other => other,
        };
    }

    /// Comes in at once, without the entry: its first frame is all of it.
    /// The theme's own animations start as they would with the entry.
    pub fn skip_entry(&mut self) {
        self.windows.go();
        self.entry = Entry::Going(Plan::Own(Duration::ZERO), self.windows.now());
    }

    /// Its next frame goes whole to the output, even if nothing of it
    /// changed: the output showed something else, such as the details view.
    pub fn show_whole(&mut self) {
        self.whole = true;
        self.window.request_redraw();
    }

    /// Its entry has begun, and its last frame is not drawn yet.
    pub fn is_entering(&self) -> bool {
        matches!(self.entry, Entry::Going(..))
    }

    pub fn has_entered(&self) -> bool {
        !matches!(self.entry, Entry::Waiting(_))
    }

    /// Whether it will look different without a change of state: an
    /// animation, or the entry.
    pub fn is_moving(&self) -> bool {
        matches!(self.entry, Entry::Going(..)) || self.window.has_active_animations()
    }

    /// Draws what changed into `target`, an output's pixels with `stride`
    /// pixels a row. None if nothing changed.
    pub fn draw(&mut self, target: &mut [Xrgb], stride: usize) -> Option<Drawn> {
        if matches!(self.entry, Entry::Waiting(_)) {
            return None;
        }
        slint::platform::update_timers_and_animations();
        let (width, height) = (self.monitor.width, self.monitor.height);
        let mut damage = Vec::new();
        let frame = &mut self.frame;
        self.window.draw_if_needed(|renderer| {
            let region = renderer.render(&mut frame.pixels, width as usize);
            damage.extend(region.iter().filter_map(|(at, size)| {
                let rect = Rect {
                    x: u32::try_from(at.x).ok()?,
                    y: u32::try_from(at.y).ok()?,
                    width: size.width,
                    height: size.height,
                };
                rect.clipped(width, height)
            }));
        });
        let now = self.windows.now();
        let whole = Rect { x: 0, y: 0, width, height };
        let (drawn, next) = match std::mem::replace(&mut self.entry, Entry::Done) {
            // Its last frame is the theme's own, and says that the entry is over.
            Entry::Going(Plan::Fade(before, length), began) => {
                let gone = now.saturating_sub(began);
                let amount = (gone.as_secs_f64() / length.as_secs_f64() * 255.0).clamp(0.0, 255.0) as u8;
                pixels::fade(&before, &self.frame, amount, target, stride);
                let entering = amount < u8::MAX;
                let next = if entering { Entry::Going(Plan::Fade(before, length), began) } else { Entry::Done };
                (Some(Drawn { damage: vec![whole], entering }), next)
            }
            Entry::Going(Plan::Own(length), began) if now.saturating_sub(began) >= length => {
                pixels::copy(&self.frame, target, stride, &[whole]);
                (Some(Drawn { damage: vec![whole], entering: false }), Entry::Done)
            }
            Entry::Going(Plan::Own(length), began) => {
                pixels::copy(&self.frame, target, stride, &damage);
                let next = Entry::Going(Plan::Own(length), began);
                (Some(Drawn { damage, entering: true }).filter(|drawn| !drawn.damage.is_empty()), next)
            }
            Entry::Done if std::mem::take(&mut self.whole) => {
                pixels::copy(&self.frame, target, stride, &[whole]);
                (Some(Drawn { damage: vec![whole], entering: false }), Entry::Done)
            }
            Entry::Done => {
                pixels::copy(&self.frame, target, stride, &damage);
                (Some(Drawn { damage, entering: false }).filter(|drawn| !drawn.damage.is_empty()), Entry::Done)
            }
            Entry::Waiting(_) => unreachable!("returned above"),
        };
        self.entry = next;
        drawn
    }

    /// The theme's own pixels, all of them, as it would show them now.
    pub fn frame(&self) -> &Frame {
        &self.frame
    }

    /// A property of the theme's own, for tests and the previewer.
    pub fn get(&self, name: &str) -> Option<Value> {
        self.instance.get_property(name).ok()
    }
}

impl fmt::Debug for Screen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Screen").field("monitor", &self.monitor).finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use mlem_core::locale::Locale;
    use mlem_core::plain::TEXT;
    use mlem_core::renderer::{Prompt, PromptKind};

    use super::*;

    const MONITOR: Monitor = Monitor { width: 640, height: 400, scale: 1.0, primary: true };

    /// Each test has a thread of its own, and Slint a platform for each.
    fn windows() -> Windows {
        Fonts::built_in().install().unwrap();
        Windows::install().unwrap()
    }

    fn bundled(name: &str) -> Theme {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../themes").join(name);
        Theme::load(Source::at(&folder), &BTreeMap::new(), OsRelease::default()).unwrap()
    }

    /// The bridge frame: a colour, and a white square in the middle.
    fn bridge(colour: [u8; 3]) -> Before {
        let mut frame = Frame::new(MONITOR.width, MONITOR.height);
        frame.pixels.fill(Xrgb::new(colour[0], colour[1], colour[2]));
        let picture = Rect { x: 280, y: 160, width: 80, height: 80 };
        for y in picture.y..picture.y + picture.height {
            for x in picture.x..picture.x + picture.width {
                frame.pixels[(y * MONITOR.width + x) as usize] = Xrgb::new(255, 255, 255);
            }
        }
        Before { colour, frame, picture: Some(picture) }
    }

    fn prompt(length: u32) -> View {
        View {
            prompt: Some(Prompt {
                kind: PromptKind::Passphrase,
                message: "Please enter passphrase for disk root:".into(),
                target: "root".into(),
                length,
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

    struct Output {
        screen: Screen,
        pixels: Vec<Xrgb>,
    }

    impl Output {
        fn new(theme: &Theme, windows: &Windows, before: Before) -> Self {
            let pixels = before.frame.pixels.clone();
            Self { screen: theme.show(windows, MONITOR, before).unwrap(), pixels }
        }

        fn draw(&mut self) -> Option<Drawn> {
            self.screen.draw(&mut self.pixels, MONITOR.width as usize)
        }

        fn count(&self, [red, green, blue]: [u8; 3]) -> usize {
            self.pixels.iter().filter(|pixel| **pixel == Xrgb::new(red, green, blue)).count()
        }
    }

    fn text() -> [u8; 3] {
        [TEXT.0, TEXT.1, TEXT.2]
    }

    #[test]
    fn the_default_theme_fades_in_and_takes_a_passphrase() {
        let windows = windows();
        let theme = Theme::built_in().unwrap();
        let mut output = Output::new(&theme, &windows, bridge([0, 0, 0]));
        assert_eq!(output.draw(), None, "nothing before the entry");
        output.screen.enter();
        windows.stop_time(Duration::ZERO);
        let first = output.draw().unwrap();
        assert!(first.entering);
        assert_eq!(output.pixels, bridge([0, 0, 0]).frame.pixels, "the fade begins at the bridge frame");
        output.screen.update(&prompt(4), Duration::ZERO);
        windows.stop_time(Duration::from_millis(200));
        assert!(output.draw().unwrap().entering);
        windows.stop_time(Duration::from_millis(1000));
        assert!(!output.draw().unwrap().entering, "the last frame of the fade is the theme's own");
        windows.stop_time(Duration::from_millis(1100));
        assert_eq!(output.draw(), None, "nothing moves");
        assert!(output.count(text()) > 40, "the prompt is in the plain look's colour");
        assert_eq!(output.pixels, output.screen.frame().pixels);
        assert_eq!(theme.problems(), []);
        // A key changes a little of it.
        output.screen.update(&prompt(5), Duration::ZERO);
        windows.stop_time(Duration::from_millis(1200));
        let drawn = output.draw().unwrap();
        // The prompt is one property, so all of the card is drawn again.
        let area: u32 = drawn.damage.iter().map(|rect| rect.width * rect.height).sum();
        assert!(area < MONITOR.width * MONITOR.height * 6 / 10, "{:?}", drawn.damage);
    }

    #[test]
    fn the_details_view_shows_the_log_in_the_theme_s_colours() {
        let windows = windows();
        let given = BTreeMap::from([("details-background".to_owned(), Loose::Text("#102030".into()))]);
        // The default theme has no such option, and says nothing about it.
        let theme = Theme::load(Source::built_in(), &given, OsRelease::default()).unwrap();
        let _ = Output::new(&theme, &windows, bridge([0, 0, 0]));
        assert_eq!(theme.problems(), []);
        let details = Theme::load(Source::details(), &theme.details_options(), OsRelease::default()).unwrap();
        let mut output = Output::new(&details, &windows, bridge([0, 0, 0]));
        let view = View { details: true, log: vec!["[    1.000000] Linux version 7.3.9".into()], ..prompt(3) };
        output.screen.update(&view, Duration::ZERO);
        output.screen.skip_entry();
        windows.stop_time(Duration::ZERO);
        assert!(!output.draw().unwrap().entering);
        assert!(output.count([0x10, 0x20, 0x30]) > 640 * 400 / 2, "its background");
        assert!(output.count(text()) > 40, "the log and the prompt");
        assert_eq!(details.problems(), []);
        // Shown again after another look: whole, though nothing changed.
        windows.stop_time(Duration::from_millis(500));
        assert_eq!(output.draw(), None);
        output.screen.show_whole();
        let drawn = output.draw().unwrap();
        assert_eq!(drawn.damage, [Rect { x: 0, y: 0, width: 640, height: 400 }]);
        assert_eq!(output.draw(), None, "once");
    }

    #[test]
    fn rise_starts_from_the_bridge_frame() {
        let windows = windows();
        let theme = bundled("rise");
        let before = bridge([10, 20, 60]);
        let mut output = Output::new(&theme, &windows, before.clone());
        output.screen.enter();
        windows.stop_time(Duration::ZERO);
        output.draw();
        assert!(output.pixels == before.frame.pixels, "the first frame is the bridge frame");
        // Frame after frame, as the renderer draws them.
        windows.stop_time(Duration::from_millis(16));
        output.draw();
        windows.stop_time(Duration::from_millis(300));
        assert!(output.draw().is_some_and(|drawn| drawn.entering));
        assert!(output.pixels != before.frame.pixels, "it moves");
        windows.stop_time(Duration::from_millis(2000));
        assert!(output.draw().is_some_and(|drawn| !drawn.entering));
        assert_eq!(theme.problems(), []);
        // The picture has risen.
        let white = |y: u32| output.pixels[(y * MONITOR.width + 320) as usize] == Xrgb::new(255, 255, 255);
        assert!(white(160 - 72) && !white(239), "risen by 72 pixels");
        let Some(Value::Struct(pulse)) = output.screen.get("pulse") else { panic!("no pulse") };
        let Some(Value::Model(images)) = pulse.get_field("images") else { panic!("no images") };
        assert_eq!(slint::Model::row_count(images), 24);
    }

    #[test]
    fn minimal_shows_a_field() {
        let windows = windows();
        let theme = bundled("minimal");
        let mut output = Output::new(&theme, &windows, bridge([0, 0, 0]));
        output.screen.enter();
        output.screen.update(&prompt(6), Duration::ZERO);
        windows.stop_time(Duration::from_millis(2000));
        output.draw();
        assert_eq!(theme.problems(), []);
        assert!(output.count([0x10, 0x10, 0x18]) > output.pixels.len() / 2, "its own background");
        assert!(output.count(text()) > 40);
    }

    #[test]
    fn options_that_do_not_fit_are_said_once() {
        let windows = windows();
        let given = BTreeMap::from([
            ("accent".to_owned(), Loose::Text("blue".into())),
            ("spinner-size".to_owned(), Loose::Number(40.0)),
            ("no-such-option".to_owned(), Loose::Truth(true)),
        ]);
        let theme = Theme::load(Source::built_in(), &given, OsRelease::default()).unwrap();
        for _ in 0..2 {
            theme.show(&windows, MONITOR, bridge([0, 0, 0])).unwrap();
        }
        let problems: Vec<String> = theme.problems().iter().map(ToString::to_string).collect();
        assert_eq!(problems.len(), 2, "{problems:#?}");
        assert!(problems[0].starts_with("mlem.toml: theme_options.accent: expected a colour"), "{problems:#?}");
        assert!(problems[1].starts_with("mlem.toml: theme_options.no-such-option: the theme has no option"));
        let described = theme.options(&windows).unwrap();
        assert!(described.iter().any(|option| option.name == "spinner-size" && option.value == "40"), "{described:?}");
    }

    /// A folder of themes for a test, beside the bundled `rise`.
    fn themes_beside_rise(test: &str) -> PathBuf {
        let themes = std::env::temp_dir().join(format!("mlem-theme-{test}-{}", std::process::id()));
        let rise = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../themes/rise");
        copy(&rise, &themes.join("rise"));
        themes
    }

    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &to.join(entry.file_name()));
            } else {
                std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
            }
        }
    }

    /// A red square, as a PNG.
    fn red_png(side: u32) -> Vec<u8> {
        let picture = image::RgbaImage::from_pixel(side, side, image::Rgba([255, 0, 0, 255]));
        let mut png = Vec::new();
        picture.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        png
    }

    #[test]
    fn a_theme_on_top_of_another_keeps_the_rest() {
        let windows = windows();
        let themes = themes_beside_rise("extends");
        let mine = themes.join("mine");
        std::fs::create_dir_all(&mine).unwrap();
        // Its own mark, in its own folder; the pulse is still rise's.
        std::fs::write(mine.join("theme.toml"), "[theme]\nextends = \"rise\"\n[defaults]\nmark = \"mine.png\"\n")
            .unwrap();
        std::fs::write(mine.join("mine.png"), red_png(96)).unwrap();
        let source = Source::at_among(&mine, &[]);
        let names: Vec<&str> = source.layers().iter().map(|layer| layer.name.as_str()).collect();
        assert_eq!(names, ["mine", "rise"]);
        assert_eq!(source.entry(), themes.join("rise/rise.slint"));
        let theme = Theme::load(source, &BTreeMap::new(), OsRelease::default()).unwrap();
        let mut output = Output::new(&theme, &windows, Before { picture: None, ..bridge([0, 0, 0]) });
        output.screen.enter();
        for ms in [0, 16, 2000, 4000] {
            windows.stop_time(Duration::from_millis(ms));
            output.draw();
        }
        assert_eq!(theme.problems(), []);
        assert!(output.count([255, 0, 0]) > 80 * 80, "its own mark");
        let Some(Value::Struct(pulse)) = output.screen.get("pulse") else { panic!("no pulse") };
        let Some(Value::Model(images)) = pulse.get_field("images") else { panic!("no images") };
        assert_eq!(slint::Model::row_count(images), 24, "rise's pulse, from rise's folder");
        std::fs::remove_dir_all(&themes).unwrap();
    }

    #[test]
    fn a_theme_on_top_of_another_can_use_its_parts() {
        let windows = windows();
        let themes = std::env::temp_dir().join(format!("mlem-theme-parts-{}", std::process::id()));
        for name in ["base", "mine"] {
            std::fs::create_dir_all(themes.join(name)).unwrap();
        }
        std::fs::write(
            themes.join("base/theme.slint"),
            concat!(
                "export component Band inherits Rectangle { in property <color> ink; height: 40px; background: self.ink; }\n",
                "export component Splash inherits Window { in property <color> ink: #00ff00; Band { y: 0; ink: root.ink; } }\n",
            ),
        )
        .unwrap();
        // Its own Splash, with the band of the theme it extends, twice.
        std::fs::write(themes.join("mine/theme.toml"), "[theme]\nextends = \"base\"\nentry = \"mine.slint\"\n")
            .unwrap();
        std::fs::write(
            themes.join("mine/mine.slint"),
            concat!(
                "import { Band } from \"@base/theme.slint\";\n",
                "export component Splash inherits Window {\n    in property <color> ink: #ff0000;\n",
                "    Band { y: 0; ink: root.ink; }\n    Band { y: 100px; ink: #0000ff; }\n}\n",
            ),
        )
        .unwrap();
        let theme =
            Theme::load(Source::at_among(&themes.join("mine"), &[]), &BTreeMap::new(), OsRelease::default()).unwrap();
        let mut output = Output::new(&theme, &windows, bridge([0, 0, 0]));
        output.screen.skip_entry();
        windows.stop_time(Duration::ZERO);
        output.draw();
        assert_eq!(theme.problems(), []);
        assert_eq!((output.count([255, 0, 0]), output.count([0, 0, 255])), (640 * 40, 640 * 40));
        std::fs::remove_dir_all(&themes).unwrap();
    }

    #[test]
    fn a_chain_that_cannot_be_followed_is_not_used() {
        let themes = std::env::temp_dir().join(format!("mlem-theme-chains-{}", std::process::id()));
        for (name, extends) in [("a", "b"), ("b", "a"), ("orphan", "gone"), ("odd", "../etc")] {
            std::fs::create_dir_all(themes.join(name)).unwrap();
            std::fs::write(themes.join(name).join("theme.toml"), format!("[theme]\nextends = \"{extends}\"\n"))
                .unwrap();
        }
        let why = |name: &str| {
            let problems =
                Theme::load(Source::at_among(&themes.join(name), &[]), &BTreeMap::new(), OsRelease::default())
                    .unwrap_err();
            problems.iter().map(ToString::to_string).collect::<Vec<_>>()
        };
        assert_eq!(why("a"), ["theme.toml: theme.extends: \"a\" makes a loop (a -> b -> a)"]);
        assert!(why("orphan")[0].starts_with("theme.toml: theme.extends: there is no theme \"gone\" in "));
        assert_eq!(why("odd"), ["theme.toml: theme.extends: \"../etc\" cannot be the name of a theme"]);
        // Nine deep is one too many.
        for depth in 0..10 {
            let folder = themes.join(format!("deep{depth}"));
            std::fs::create_dir_all(&folder).unwrap();
            let text = if depth < 9 { format!("[theme]\nextends = \"deep{}\"\n", depth + 1) } else { String::new() };
            std::fs::write(folder.join("theme.toml"), text).unwrap();
        }
        assert_eq!(why("deep0"), ["theme.toml: theme.extends: more than 8 themes deep"]);
        assert_eq!(Source::at_among(&themes.join("deep1"), &[]).layers().len(), 9);
        std::fs::remove_dir_all(&themes).unwrap();
    }

    #[test]
    fn the_built_in_theme_can_be_extended() {
        let windows = windows();
        let folder = std::env::temp_dir().join(format!("mlem-theme-on-default-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("theme.toml"),
            "[theme]\nextends = \"default\"\n[defaults]\nbackdrop = \"#ff0000\"\n",
        )
        .unwrap();
        let source = Source::at_among(&folder, &[]);
        assert!(source.layers()[1].is_built_in());
        let theme = Theme::load(source, &BTreeMap::new(), OsRelease::default()).unwrap();
        let mut output = Output::new(&theme, &windows, bridge([0, 0, 0]));
        output.screen.enter();
        windows.stop_time(Duration::from_millis(2000));
        output.draw();
        assert_eq!(theme.problems(), []);
        assert!(output.count([255, 0, 0]) > 640 * 400 / 2);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_broken_theme_says_why() {
        let folder = std::env::temp_dir().join(format!("mlem-theme-broken-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let problems = |text: &str| {
            std::fs::write(folder.join("theme.slint"), text).unwrap();
            let problems = Theme::load(Source::at(&folder), &BTreeMap::new(), OsRelease::default()).unwrap_err();
            problems.iter().map(ToString::to_string).collect::<Vec<_>>()
        };
        let syntax = problems("export component Splash inherits Window {\n  width: 3apples;\n}\n");
        assert!(syntax[0].starts_with("theme.slint:2:10 "), "{syntax:?}");
        let none = problems("export component Greeter inherits Window { }\n");
        assert!(none[0].starts_with("theme.slint") && none[0].contains("Splash"), "{none:?}");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_theme_speaks_the_language_of_the_system() {
        let windows = windows();
        let themes = std::env::temp_dir().join(format!("mlem-theme-words-{}", std::process::id()));
        for name in ["base", "mine"] {
            std::fs::create_dir_all(themes.join(name).join("lang")).unwrap();
        }
        std::fs::write(themes.join("base/lang/fr.po"), "msgid \"Hello\"\nmsgstr \"Salut\"\n").unwrap();
        // Its own word for it, and one entry that cannot be used.
        std::fs::write(
            themes.join("mine/lang/fr.po"),
            "msgid \"Hello\"\nmsgstr \"Bonjour\"\nmsgid \"{} left\"\nmsgstr \"reste\"\n",
        )
        .unwrap();
        std::fs::write(themes.join("mine/theme.toml"), "[theme]\nextends = \"base\"\nentry = \"theme.slint\"\n")
            .unwrap();
        std::fs::write(
            themes.join("mine/theme.slint"),
            concat!(
                "export component Splash inherits Window {\n",
                "    Rectangle { y: 0; height: 50px; background: @tr(\"Hello\") == \"Bonjour\" ? #ff0000 : #0000ff; }\n",
                "    Rectangle { y: 50px; height: 50px; background: @tr(\"Restarting\") == \"Redémarrage\" ? #00ff00 : #0000ff; }\n",
                "}\n",
            ),
        )
        .unwrap();
        let source = Source::at_among(&themes.join("mine"), &[]);
        let draw = |source: Source| {
            let theme = Theme::load(source, &BTreeMap::new(), OsRelease::default()).unwrap();
            let mut output = Output::new(&theme, &windows, bridge([0, 0, 0]));
            output.screen.skip_entry();
            windows.stop_time(Duration::ZERO);
            output.draw();
            (output.count([255, 0, 0]), output.count([0, 255, 0]), output.count([0, 0, 255]), theme.problems().len())
        };
        let (red, green, blue, problems) = draw(source.clone().speaking(&Locale::from_name("fr_FR.UTF-8")));
        assert!(red > 0 && green > 0 && blue == 0, "{red} {green} {blue}");
        assert_eq!(problems, 1, "the entry with a place too few");
        let (red, green, blue, problems) = draw(source.clone());
        assert!(red == 0 && green == 0 && blue > 0, "in English, {red} {green} {blue}");
        assert_eq!(problems, 0);
        assert_eq!(source.limits().len(), 1, "in every language, not only the one it speaks");
        std::fs::remove_dir_all(&themes).unwrap();
    }

    /// A theme's `init` runs before its options are set, so it cannot pass
    /// them on to `Style`: a two-way binding does (docs/design/themes.md,
    /// "A theme from ready-made parts").
    #[test]
    fn an_option_reaches_the_parts_through_a_binding() {
        let windows = windows();
        let folder = std::env::temp_dir().join(format!("mlem-theme-binding-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("theme.slint"),
            concat!(
                "import { Style } from \"@mlem-widgets\";\n",
                "export component Splash inherits Window {\n",
                "    in-out property <color> accent <=> Style.accent;\n",
                "    in property <color> ink: #00ff00;\n",
                "    init => { Style.accent = #0000ff; Style.ink = root.ink; }\n",
                "    Rectangle { y: 0; height: 50px; background: Style.accent; }\n",
                "    Rectangle { y: 50px; height: 50px; background: Style.ink; }\n",
                "}\n",
            ),
        )
        .unwrap();
        let draw = |options: &BTreeMap<String, Loose>| {
            let theme = Theme::load(Source::at_among(&folder, &[]), options, OsRelease::default()).unwrap();
            let mut output = Output::new(&theme, &windows, bridge([0, 0, 0]));
            output.screen.skip_entry();
            windows.stop_time(Duration::ZERO);
            output.draw();
            (output.count([255, 0, 0]) > 0, output.count([0, 0, 255]) > 0, output.count([0, 255, 0]) > 0)
        };
        let red = || Loose::Text("#ff0000".into());
        let set = draw(&BTreeMap::from([("accent".to_owned(), red()), ("ink".to_owned(), red())]));
        let unset = draw(&BTreeMap::new());
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(set, (true, false, true), "the bound option is red; the one copied in init is still the default");
        assert_eq!(unset, (false, true, true), "the theme's defaults");
    }
}
