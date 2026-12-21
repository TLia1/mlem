//! `theme.toml`, the part of a theme that is no Slint code, and where themes
//! are (docs/design/themes.md, "Theme folder"). Mrrp's, with what a splash
//! needs besides: picture sequences, fonts, phases and transitions.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use toml::Spanned;
use toml::de::DeValue;

use super::reader::{Mistake, Value, Word, read_file};
use super::{Loose, Problem, Severity};
use crate::renderer::Phase;

/// Where themes are: those of the administrator win over those of packages.
pub const THEMES: [&str; 2] = ["/etc/mlem/themes", "/usr/share/mlem/themes"];

/// In the folder of every theme.
pub const THEME_FILE: &str = "theme.toml";

/// The theme that is part of the renderer, and always there.
pub const DEFAULT: &str = "default";

/// Not a theme: `mlemd`'s own drawing, without a renderer
/// (docs/design/rendering.md, "The plain look").
pub const PLAIN: &str = "plain";

/// The version of `@mlem` that this Mlem has.
pub const API: u32 = 1;

/// The newest edition of Slint's language that this Mlem knows: Slint is
/// pinned to 1.19.1, as in Mrrp.
pub const SLINT: (u32, u32) = (1, 19);

/// How long the default entry takes.
pub const FADE_MS: u32 = 400;

/// The most a theme's files may take, all together with those of the themes
/// it extends: the renderer unpacks them into memory
/// (docs/design/security.md, "The renderer").
pub const MOST_BYTES: u64 = 48 << 20;

/// How many themes a theme may extend, `extends` after `extends`, as in
/// Catnip (docs/design/themes.md, "A theme on top of another").
pub const MOST_PARENTS: usize = 8;

/// What a theme says about itself.
#[derive(Debug, Clone, PartialEq)]
pub struct ThemeFile {
    /// For people. The folder's name is the one that counts.
    pub name: Option<String>,
    /// The edition of Slint's language that it is written in.
    pub edition: (u32, u32),
    /// The file that has the `Splash`.
    pub entry: String,
    /// The theme it changes: everything this file does not set comes from
    /// that one (docs/design/themes.md, "A theme on top of another").
    pub extends: Option<String>,
    /// What it draws. The default theme draws the others.
    pub phases: Vec<Phase>,
    /// It draws the details view itself, with `Details`, when `Mlem.details`
    /// is true. Else Mlem draws it in the theme's place, in the colours of
    /// its options `details-background`, `details-text` and `details-accent`.
    pub own_details: bool,
    /// Options that are set unless `mlem.toml` sets them, by the names the
    /// `.slint` file gives them.
    pub defaults: BTreeMap<String, Loose>,
    /// What to make of pictures before the theme gets them, by the name of
    /// the option.
    pub images: BTreeMap<String, Recipe>,
    /// Pictures shown one after another, by the name of the option.
    pub sequences: BTreeMap<String, Sequence>,
    /// Fonts it brings, besides those its `.slint` files import.
    pub fonts: Vec<String>,
    pub entry_transition: Transition,
    pub farewell: Transition,
    /// Which layer set each key that names files: 0 for the theme itself, 1
    /// for the theme it extends, and so on. A file is in the folder of the
    /// layer that names it, as in Catnip. The keys are `theme.entry`,
    /// `fonts.files`, `defaults.NAME` and `sequences.NAME`; one that is
    /// missing is the theme's own.
    pub layers: BTreeMap<String, usize>,
}

/// The key of [`ThemeFile::layers`] for the entry.
pub const ENTRY_KEY: &str = "theme.entry";
/// The key of [`ThemeFile::layers`] for the fonts.
pub const FONTS_KEY: &str = "fonts.files";

/// How to prepare a picture. Done once for each size of output.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Recipe {
    /// The option that names the picture. None: the one that gets it.
    pub from: Option<String>,
    /// None: it keeps its size, unless `size` says something else.
    pub fit: Option<Fit>,
    /// The longer side, in logical pixels.
    pub size: Option<u32>,
    /// In logical pixels, like `drop-shadow-blur`.
    pub blur: u32,
}

/// What to do if the output has another shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// Nothing stays empty, and something is cut off.
    Cover,
    /// Nothing is cut off, and something stays empty.
    Contain,
}

/// Pictures shown one after another, such as a spinner's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sequence {
    /// Files in the theme's folder, in the order of their names: `spinner/*.png`.
    /// Only the last part of the path may have a `*`.
    pub files: String,
    pub fps: u32,
    /// Starts again after the last picture.
    pub looping: bool,
    /// The longer side, in logical pixels; None keeps the pictures' size.
    pub size: Option<u32>,
}

impl Default for Sequence {
    fn default() -> Self {
        Self { files: String::new(), fps: 30, looping: true, size: None }
    }
}

/// How a theme comes in, or goes (docs/design/themes.md, "The entry and the farewell").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transition {
    /// Mlem fades between the picture before and the theme, in so many ms.
    Fade(u32),
    /// The theme does it itself, from the bridge frame (`entry`), or to its
    /// last frame (`farewell`).
    Own,
}

impl Default for ThemeFile {
    fn default() -> Self {
        Self {
            name: None,
            edition: SLINT,
            entry: "theme.slint".to_owned(),
            extends: None,
            phases: vec![Phase::Boot, Phase::Shutdown, Phase::Reboot, Phase::Update, Phase::FirmwareUpdate],
            own_details: false,
            defaults: BTreeMap::new(),
            images: BTreeMap::new(),
            sequences: BTreeMap::new(),
            fonts: Vec::new(),
            entry_transition: Transition::Fade(FADE_MS),
            farewell: Transition::Fade(0),
            layers: BTreeMap::new(),
        }
    }
}

impl ThemeFile {
    /// Reads the `theme.toml` in `folder`. A theme without one is as the
    /// defaults have it.
    pub fn load(folder: &Path) -> (Self, Vec<Problem>) {
        let file = folder.join(THEME_FILE);
        match std::fs::read_to_string(&file) {
            Ok(text) => Self::read(&file, &text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Self::default(), Vec::new()),
            Err(e) => {
                let problem = Problem { file, place: None, severity: Severity::Error, message: e.to_string() };
                (Self::default(), vec![problem])
            }
        }
    }

    /// Reads `text`, the contents of `file`. Whatever is wrong costs the key
    /// it is about, and is said.
    pub fn read(file: &Path, text: &str) -> (Self, Vec<Problem>) {
        let mut theme = Self::default();
        let problems = theme.read_layer(file, text, 0);
        (theme, problems)
    }

    /// Reads the files of a theme and of those it extends, `layers[0]` the
    /// theme's own and the furthest last, as Catnip does: each over the one
    /// before it, key by key and table by table. A list is replaced whole.
    pub fn layered(layers: &[(PathBuf, String)]) -> (Self, Vec<Problem>) {
        let mut theme = Self::default();
        // What no layer sets is as the furthest has it, under which the
        // defaults lie.
        let furthest = layers.len().saturating_sub(1);
        for key in [ENTRY_KEY, FONTS_KEY] {
            theme.layers.insert(key.to_owned(), furthest);
        }
        let mut problems = Vec::new();
        for (layer, (file, text)) in layers.iter().enumerate().rev() {
            problems.extend(theme.read_layer(file, text, layer));
        }
        theme.layers.retain(|_, layer| *layer > 0);
        (theme, problems)
    }

    /// Reads one layer over what is there. Whatever is wrong costs the key it
    /// is about, and is said.
    fn read_layer(&mut self, file: &Path, text: &str, layer: usize) -> Vec<Problem> {
        let theme = self;
        let before = (theme.entry.clone(), theme.fonts.clone(), theme.sequences.clone());
        let mut named = Vec::new();
        let mut problems = read_file(file, text, |root| {
            root.section("theme", |s| {
                s.read("name", &mut theme.name);
                s.read("api", &mut Api);
                let mut edition = Edition(theme.edition);
                s.read("slint", &mut edition);
                theme.edition = edition.0;
                if s.read("entry", &mut theme.entry) {
                    named.push(ENTRY_KEY.to_owned());
                }
                s.read("extends", &mut theme.extends);
                s.read("phases", &mut theme.phases);
                s.read("own_details", &mut theme.own_details);
            });
            root.entries("defaults", |_, name, value| {
                let name = normalised(name.get_ref());
                theme.defaults.insert(name.clone(), Loose::read(value)?);
                named.push(format!("defaults.{name}"));
                Ok(())
            });
            root.tables("images", |name, s| {
                let recipe = theme.images.entry(normalised(name)).or_default();
                s.read("from", &mut recipe.from);
                recipe.from = recipe.from.take().map(|name| normalised(&name));
                s.read("fit", &mut recipe.fit);
                s.read("size", &mut recipe.size);
                s.read("blur", &mut recipe.blur);
            });
            root.tables("sequences", |name, s| {
                let name = normalised(name);
                let sequence = theme.sequences.entry(name.clone()).or_default();
                if s.read("files", &mut sequence.files) {
                    named.push(format!("sequences.{name}"));
                }
                s.read("fps", &mut sequence.fps);
                s.read("loop", &mut sequence.looping);
                s.read("size", &mut sequence.size);
            });
            root.section("fonts", |s| {
                if s.read("files", &mut theme.fonts) {
                    named.push(FONTS_KEY.to_owned());
                }
            });
            root.section("transitions", |s| {
                s.read("entry", &mut theme.entry_transition);
                s.read("farewell", &mut theme.farewell);
            });
        });
        let mut wrong = |key: String, message: String| {
            named.retain(|named| *named != key);
            problems.push(Problem { file: file.to_owned(), place: None, severity: Severity::Error, message });
        };
        if !is_inside(&theme.entry) || !theme.entry.ends_with(".slint") {
            wrong(
                ENTRY_KEY.to_owned(),
                format!("theme.entry: {:?} is no .slint file in the theme's folder", theme.entry),
            );
            theme.entry = before.0;
        }
        if theme.fonts.iter().any(|font| !is_inside(font)) {
            for font in theme.fonts.iter().filter(|font| !is_inside(font)) {
                wrong(FONTS_KEY.to_owned(), format!("fonts.files: {font:?} is not in the theme's folder"));
            }
            theme.fonts = before.1;
        }
        let outside: Vec<String> = theme
            .sequences
            .iter()
            .filter(|(_, sequence)| !is_inside(&sequence.files) || sequence.fps == 0)
            .map(|(name, _)| name.clone())
            .collect();
        for name in outside {
            let message = format!("sequences.{name}: its files have to be in the theme's folder, at 1 fps or more");
            wrong(format!("sequences.{name}"), message);
            // What the layers below had, if it was right.
            match before.2.get(&name) {
                Some(sequence) => theme.sequences.insert(name, sequence.clone()),
                None => theme.sequences.remove(&name),
            };
        }
        for key in named {
            theme.layers.insert(key, layer);
        }
        problems
    }

    /// The layer whose folder has the files that `key` names: see
    /// [`Self::layers`].
    pub fn layer_of(&self, key: &str) -> usize {
        self.layers.get(key).copied().unwrap_or(0)
    }

    /// The files it names besides its `.slint` files: what `mlem bundle`
    /// takes with it. `names` are every file of the folder, as paths in it.
    pub fn named_files(&self, names: &[String]) -> Vec<String> {
        let mut files: Vec<String> = self.fonts.clone();
        let texts = self.defaults.values().flat_map(Loose::texts);
        files.extend(texts.filter(|text| names.iter().any(|name| name == text)).map(str::to_owned));
        for sequence in self.sequences.values() {
            files.extend(names.iter().filter(|name| matches(&sequence.files, name)).cloned());
        }
        files.sort();
        files.dedup();
        files
    }
}

/// Slint's names have `-` where TOML's often have `_`.
pub fn normalised(name: &str) -> String {
    name.replace('_', "-")
}

/// Whether `path` names something in a theme's folder: relative, and never
/// above it.
pub fn is_inside(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\0')
        && path.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
}

/// Whether `name`, a path in a theme's folder, is one of `pattern`'s files.
/// A `*` stands for any characters but `/`, and only in the last part.
pub fn matches(pattern: &str, name: &str) -> bool {
    let (folder, file) = pattern.rsplit_once('/').map_or(("", pattern), |(folder, file)| (folder, file));
    let (name_folder, name_file) = name.rsplit_once('/').map_or(("", name), |(folder, file)| (folder, file));
    if folder != name_folder {
        return false;
    }
    let mut parts = file.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = name_file.strip_prefix(first) else { return false };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else { return rest.is_empty() };
    for part in middle {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    rest.len() >= last.len() && rest.ends_with(last)
}

impl Word for Fit {
    const ALL: &'static [(&'static str, Self)] = &[("cover", Self::Cover), ("contain", Self::Contain)];
}

impl Word for Phase {
    const ALL: &'static [(&'static str, Self)] = &[
        ("boot", Self::Boot),
        ("shutdown", Self::Shutdown),
        ("reboot", Self::Reboot),
        ("update", Self::Update),
        ("firmware-update", Self::FirmwareUpdate),
    ];
}

impl Value for Transition {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        const WANTED: &str = "\"own\", \"none\", or \"fade\" with a time such as \"fade 400ms\"";
        let text = String::read(value)?;
        let mut words = text.split_whitespace();
        let transition = match (words.next(), words.next(), words.next()) {
            (Some("own"), None, _) => Some(Self::Own),
            (Some("none"), None, _) => Some(Self::Fade(0)),
            (Some("fade"), None, _) => Some(Self::Fade(FADE_MS)),
            (Some("fade"), Some(time), None) => milliseconds(time).filter(|ms| *ms <= 5000).map(Self::Fade),
            _ => None,
        };
        transition.ok_or_else(|| Mistake::new(value, format!("expected {WANTED}, up to 5s, not {text:?}")))
    }
}

/// `400ms` or `0.4s`.
fn milliseconds(text: &str) -> Option<u32> {
    if let Some(ms) = text.strip_suffix("ms") {
        return ms.parse().ok();
    }
    let seconds: f64 = text.strip_suffix('s')?.parse().ok()?;
    (seconds.is_finite() && seconds >= 0.0).then(|| (seconds * 1000.0).round() as u32)
}

/// Holds nothing: there is only one that can be read.
struct Api;

impl Value for Api {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        match u32::read(value)? {
            API => Ok(Self),
            other => Err(Mistake::new(value, format!("this Mlem has version {API} of @mlem, not {other}"))),
        }
    }
}

struct Edition((u32, u32));

impl Value for Edition {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        let text = String::read(value)?;
        let parse = || {
            let (major, minor) = text.split_once('.')?;
            Some(Self((major.parse().ok()?, minor.parse().ok()?)))
        };
        match parse() {
            None => Err(Mistake::new(value, format!("expected an edition such as \"1.19\", not {text:?}"))),
            Some(Self(edition)) if edition > SLINT => {
                Err(Mistake::new(value, format!("this Mlem knows Slint up to {}.{}, not {text}", SLINT.0, SLINT.1)))
            }
            Some(edition) => Ok(edition),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> (ThemeFile, Vec<String>) {
        let (theme, problems) = ThemeFile::read(Path::new("/t/theme.toml"), text);
        (theme, problems.iter().map(ToString::to_string).collect())
    }

    #[test]
    fn reads_what_the_design_shows() {
        let (theme, problems) = read(concat!(
            "[theme]\nname = \"My theme\"\napi = 1\nslint = \"1.18\"\nentry = \"main.slint\"\n",
            "phases = [\"boot\", \"shutdown\", \"update\"]\n",
            "[defaults]\naccent = \"#89b4fa\"\nlogo_size = 128\n",
            "[images]\nlogo = { size = 128 }\nback = { from = \"wall_paper\", fit = \"cover\", blur = 8 }\n",
            "[sequences]\nspinner = { files = \"spinner/*.png\", fps = 30, loop = false, size = 48 }\n",
            "[fonts]\nfiles = [\"fonts/Inter-Medium.ttf\"]\n",
            "[transitions]\nentry = \"own\"\nfarewell = \"fade 0.25s\"\n",
        ));
        assert_eq!(problems, [""; 0]);
        assert_eq!(
            (theme.name.as_deref(), theme.edition, theme.entry.as_str()),
            (Some("My theme"), (1, 18), "main.slint")
        );
        assert_eq!(theme.phases, [Phase::Boot, Phase::Shutdown, Phase::Update]);
        assert_eq!(theme.defaults.get("logo-size"), Some(&Loose::Number(128.0)));
        assert_eq!(theme.images["logo"], Recipe { size: Some(128), ..Recipe::default() });
        let back = Recipe { from: Some("wall-paper".into()), fit: Some(Fit::Cover), size: None, blur: 8 };
        assert_eq!(theme.images["back"], back);
        let spinner = Sequence { files: "spinner/*.png".into(), fps: 30, looping: false, size: Some(48) };
        assert_eq!(theme.sequences["spinner"], spinner);
        assert_eq!(theme.fonts, ["fonts/Inter-Medium.ttf"]);
        assert_eq!((theme.entry_transition, theme.farewell), (Transition::Own, Transition::Fade(250)));
        assert_eq!(read("").0, ThemeFile::default());
    }

    #[test]
    fn what_is_wrong_costs_only_its_key() {
        let (theme, problems) = read(concat!(
            "[theme]\napi = 2\nslint = \"1.20\"\nentry = \"../x.slint\"\nphases = [\"bot\"]\nextends = \"default\"\n",
            "[sequences]\nspinner = { files = \"/etc/*\" }\n",
            "[fonts]\nfiles = [\"../a.ttf\"]\n",
            "[transitions]\nentry = \"slide\"\n",
        ));
        assert_eq!(theme.entry, "theme.slint");
        assert_eq!(theme.edition, SLINT);
        assert!(theme.sequences.is_empty() && theme.fonts.is_empty());
        for expected in [
            "theme.toml:2:7 theme.api: this Mlem has version 1 of @mlem, not 2",
            "theme.toml:3:9 theme.slint: this Mlem knows Slint up to 1.19, not 1.20",
            "theme.toml:5:11 theme.phases: expected \"boot\", \"shutdown\", \"reboot\", \"update\" or \"firmware-update\", not \"bot\"",
            "theme.toml:12:9 transitions.entry: expected \"own\", \"none\", or \"fade\" with a time such as \"fade 400ms\", up to 5s, not \"slide\"",
            "theme.toml: theme.entry: \"../x.slint\" is no .slint file in the theme's folder",
            "theme.toml: fonts.files: \"../a.ttf\" is not in the theme's folder",
            "theme.toml: sequences.spinner: its files have to be in the theme's folder, at 1 fps or more",
        ] {
            assert!(problems.iter().any(|problem| problem == expected), "{expected}\nin {problems:#?}");
        }
    }

    #[test]
    fn layers_are_read_over_each_other_as_in_catnip() {
        let layers = [
            (
                "/t/mine/theme.toml",
                concat!(
                    "[theme]\nname = \"Mine\"\nextends = \"rise\"\nphases = [\"boot\"]\n",
                    "[defaults]\naccent = \"#ff0000\"\nlogo = \"logo.png\"\n",
                    "[images]\nlogo = { size = 64 }\n",
                    "[sequences]\npulse = { fps = 12 }\n",
                ),
            ),
            (
                "/t/rise/theme.toml",
                concat!(
                    "[theme]\nname = \"Rise\"\nentry = \"rise.slint\"\nextends = \"base\"\n",
                    "[defaults]\nlogo = \"mark.png\"\nsize = 3\n",
                    "[images]\nlogo = { size = 96, fit = \"contain\" }\n",
                    "[sequences]\npulse = { files = \"pulse/*.png\", fps = 24 }\n",
                    "[transitions]\nentry = \"own\"\n",
                ),
            ),
            ("/t/base/theme.toml", "[theme]\nphases = [\"boot\", \"shutdown\"]\n[fonts]\nfiles = [\"a.ttf\"]\n"),
        ]
        .map(|(file, text)| (PathBuf::from(file), text.to_owned()));
        let (theme, problems) = ThemeFile::layered(&layers);
        assert_eq!(problems, []);
        assert_eq!((theme.name.as_deref(), theme.entry.as_str()), (Some("Mine"), "rise.slint"));
        assert_eq!(theme.extends.as_deref(), Some("rise"));
        assert_eq!(theme.phases, [Phase::Boot], "a list is replaced whole");
        assert_eq!(theme.entry_transition, Transition::Own);
        assert_eq!(theme.defaults["logo"], Loose::Text("logo.png".into()));
        assert_eq!(theme.defaults["size"], Loose::Number(3.0));
        assert_eq!(theme.images["logo"], Recipe { size: Some(64), fit: Some(Fit::Contain), ..Recipe::default() });
        let pulse = Sequence { files: "pulse/*.png".into(), fps: 12, ..Sequence::default() };
        assert_eq!(theme.sequences["pulse"], pulse, "key by key");
        assert_eq!(theme.fonts, ["a.ttf"]);
        // Each file is in the folder of the layer that names it.
        let layers: Vec<_> = ["theme.entry", "defaults.logo", "defaults.size", "sequences.pulse", "fonts.files"]
            .iter()
            .map(|key| theme.layer_of(key))
            .collect();
        assert_eq!(layers, [1, 0, 1, 1, 2]);
        // What nobody sets is the furthest layer's.
        let two = [layers_of("[theme]\nextends = \"x\"\n"), layers_of("")];
        assert_eq!(ThemeFile::layered(&two).0.layer_of(ENTRY_KEY), 1);
        assert_eq!(ThemeFile::layered(&two[..1]).0.layer_of(ENTRY_KEY), 0);
    }

    fn layers_of(text: &str) -> (PathBuf, String) {
        (PathBuf::from("/t/theme.toml"), text.to_owned())
    }

    #[test]
    fn a_wrong_key_in_a_layer_keeps_what_is_below() {
        let layers = [
            layers_of("[theme]\nentry = \"../x.slint\"\n[fonts]\nfiles = [\"/a.ttf\"]\n"),
            layers_of("[theme]\nentry = \"own.slint\"\n[fonts]\nfiles = [\"b.ttf\"]\n"),
        ];
        let (theme, problems) = ThemeFile::layered(&layers);
        assert_eq!((theme.entry.as_str(), theme.layer_of(ENTRY_KEY)), ("own.slint", 1));
        assert_eq!((theme.fonts.as_slice(), theme.layer_of(FONTS_KEY)), (&["b.ttf".to_owned()][..], 1));
        assert_eq!(problems.len(), 2, "{problems:?}");
    }

    #[test]
    fn patterns_match_files_of_one_folder() {
        assert!(matches("spinner/*.png", "spinner/0001.png"));
        assert!(matches("*", "logo.png") && matches("a*b*c", "abc") && matches("a*b*c", "a-b-b-c"));
        assert!(!matches("spinner/*.png", "spinner/0001.svg"));
        assert!(!matches("spinner/*.png", "spinner/deep/0001.png"));
        assert!(!matches("spinner/*.png", "0001.png"));
        assert!(!matches("a*a", "a") && matches("logo.png", "logo.png") && !matches("logo.png", "logo.pngx"));
    }

    #[test]
    fn only_what_is_inside_the_folder() {
        assert!(is_inside("a/b.png") && is_inside("spinner/*.png"));
        for outside in ["", "/a", "../a", "a/../../b", "a//b", "./a"] {
            assert!(!is_inside(outside), "{outside}");
        }
    }

    #[test]
    fn the_files_a_theme_names() {
        let (theme, _) = read(concat!(
            "[defaults]\nlogo = \"logo.png\"\nname = \"not a file\"\nlist = [\"a.png\"]\n",
            "[sequences]\nspinner = { files = \"s/*.png\" }\n[fonts]\nfiles = [\"f.ttf\"]\n",
        ));
        let names = ["logo.png", "a.png", "s/1.png", "s/2.png", "s/x.svg", "other.png"].map(str::to_owned);
        assert_eq!(theme.named_files(&names), ["a.png", "f.ttf", "logo.png", "s/1.png", "s/2.png"]);
    }
}
