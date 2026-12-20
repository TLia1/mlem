//! `mlem.toml` (docs/design/configuration.md, "Settings").
//!
//! Every setting has a default that is built in, and a file only changes
//! what it names. Whatever is wrong with a file is reported with its line
//! and column, and costs no more than the setting it is about.
//!
//! `mlem bundle` reads the files, in the order of [`is_fragment`], and puts
//! what they make into the bundle with [`Config::to_toml`]; `mlemd` reads it
//! back from there with the same code. Nothing here opens a file but
//! [`theme::ThemeFile::load`].

mod reader;
pub mod theme;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use toml::Spanned;
use toml::de::DeValue;

use crate::plain::Rgb;
use reader::{Mistake, Section, Value, Word};
pub use reader::{Place, Problem, Severity, nearest, summary};

/// Where the administrator's files are.
pub const FOLDER: &str = "/etc/mlem";
/// The file that people edit, in [`FOLDER`].
pub const MAIN_FILE: &str = "mlem.toml";
/// The folder of fragments, read after it in the order of their names.
pub const FRAGMENTS: &str = "mlem.d";

/// The format that this Mlem reads.
const VERSION: u32 = 1;

/// Everything that can be set. `packaging/mlem.toml` says what each does.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Config {
    pub splash: Splash,
    /// The theme's own options, by the names its `[defaults]` gives them:
    /// whether they fit is for the theme to say (M4).
    pub theme_options: BTreeMap<String, Loose>,
    pub display: Display,
    pub unlock: Unlock,
    pub handoff: Handoff,
    pub shutdown: Shutdown,
    pub plain: Plain,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Splash {
    /// A folder in `/etc/mlem/themes` or `/usr/share/mlem/themes`.
    pub theme: String,
    /// Start with the log shown.
    pub details: bool,
    /// Seconds of the bridge frame alone before the theme comes in.
    pub show_after: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Display {
    /// Seconds to wait for the real GPU before animating on `simpledrm`.
    pub gpu_wait: u32,
    pub scale: Scale,
    /// Also show the splash on outputs the firmware left dark.
    pub light_dark_outputs: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Scale {
    Auto,
    Fixed(f32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unlock {
    pub feedback: Feedback,
    /// Empty: the layout of `/etc/vconsole.conf`.
    pub layouts: Vec<String>,
    pub show_layout: ShowLayout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feedback {
    /// A dot for each character.
    Dots,
    /// Nothing shows how much was typed.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShowLayout {
    /// When there is more than one.
    Auto,
    Always,
    Never,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handoff {
    /// Believe Catnip's handoff variable.
    pub catnip: bool,
    /// Use the BGRT when there is nothing better.
    pub firmware_logo: bool,
    /// Write `/run/mlem/handoff.toml` for the display manager.
    pub record: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shutdown {
    /// The splash at reboot and power-off.
    pub enable: bool,
}

/// The plain look's colours, when the theme gives none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plain {
    pub background: Rgb,
    pub text: Rgb,
}

/// A value of any type that TOML and themes have in common.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Loose {
    Text(String),
    Number(f64),
    Truth(bool),
    List(Vec<Self>),
    Table(BTreeMap<String, Self>),
}

impl Default for Splash {
    fn default() -> Self {
        Self { theme: "default".to_owned(), details: false, show_after: 0 }
    }
}

impl Default for Display {
    fn default() -> Self {
        Self { gpu_wait: 3, scale: Scale::Auto, light_dark_outputs: true }
    }
}

impl Default for Unlock {
    fn default() -> Self {
        Self { feedback: Feedback::Dots, layouts: Vec::new(), show_layout: ShowLayout::Auto }
    }
}

impl Default for Handoff {
    fn default() -> Self {
        Self { catnip: true, firmware_logo: true, record: true }
    }
}

impl Default for Shutdown {
    fn default() -> Self {
        Self { enable: true }
    }
}

impl Default for Plain {
    fn default() -> Self {
        Self { background: crate::plain::BACKGROUND, text: crate::plain::TEXT }
    }
}

impl Config {
    /// Changes what `text`, the contents of `file`, sets. With a mistake in
    /// the TOML itself, nothing of the file is used.
    pub fn apply(&mut self, file: &Path, text: &str) -> Vec<Problem> {
        reader::read_file(file, text, |root| self.read(root))
    }

    fn read(&mut self, root: &mut Section<'_>) {
        root.read("version", &mut Version);
        root.section("splash", |s| {
            s.read("theme", &mut self.splash.theme);
            s.read("details", &mut self.splash.details);
            s.read("show_after", &mut self.splash.show_after);
        });
        root.entries("theme_options", |_, name, value| {
            self.theme_options.insert(name.get_ref().to_string(), Loose::read(value)?);
            Ok(())
        });
        root.section("display", |s| {
            s.read("gpu_wait", &mut self.display.gpu_wait);
            s.read("scale", &mut self.display.scale);
            s.read("light_dark_outputs", &mut self.display.light_dark_outputs);
        });
        root.section("unlock", |s| {
            s.read("feedback", &mut self.unlock.feedback);
            s.read("layouts", &mut self.unlock.layouts);
            s.read("show_layout", &mut self.unlock.show_layout);
        });
        root.section("handoff", |s| {
            s.read("catnip", &mut self.handoff.catnip);
            s.read("firmware_logo", &mut self.handoff.firmware_logo);
            s.read("record", &mut self.handoff.record);
        });
        root.section("shutdown", |s| {
            s.read("enable", &mut self.shutdown.enable);
        });
        root.section("plain", |s| {
            s.read("background", &mut self.plain.background);
            s.read("text", &mut self.plain.text);
        });
    }

    /// All of it, as `mlem.toml` would say it: what `mlem bundle` puts into
    /// the bundle, and [`Config::apply`] reads back the same.
    pub fn to_toml(&self) -> String {
        let mut out = format!("version = {VERSION}\n");
        let flag = |value: bool| if value { "true" } else { "false" };
        let _ = write!(
            out,
            "\n[splash]\ntheme = {}\ndetails = {}\nshow_after = {}\n",
            quoted(&self.splash.theme),
            flag(self.splash.details),
            self.splash.show_after
        );
        out.push_str("\n[theme_options]\n");
        for (name, value) in &self.theme_options {
            let _ = writeln!(out, "{} = {}", quoted(name), value.to_toml());
        }
        let scale = match self.display.scale {
            Scale::Auto => quoted("auto"),
            Scale::Fixed(scale) => format!("{scale:?}"),
        };
        let _ = write!(
            out,
            "\n[display]\ngpu_wait = {}\nscale = {scale}\nlight_dark_outputs = {}\n",
            self.display.gpu_wait,
            flag(self.display.light_dark_outputs)
        );
        let layouts: Vec<String> = self.unlock.layouts.iter().map(|layout| quoted(layout)).collect();
        let _ = write!(
            out,
            "\n[unlock]\nfeedback = {}\nlayouts = [{}]\nshow_layout = {}\n",
            quoted(word(self.unlock.feedback)),
            layouts.join(", "),
            quoted(word(self.unlock.show_layout))
        );
        let _ = write!(
            out,
            "\n[handoff]\ncatnip = {}\nfirmware_logo = {}\nrecord = {}\n",
            flag(self.handoff.catnip),
            flag(self.handoff.firmware_logo),
            flag(self.handoff.record)
        );
        let _ = write!(out, "\n[shutdown]\nenable = {}\n", flag(self.shutdown.enable));
        let _ = write!(
            out,
            "\n[plain]\nbackground = {}\ntext = {}\n",
            quoted(&colour(self.plain.background)),
            quoted(&colour(self.plain.text))
        );
        out
    }
}

/// Whether a file in [`FRAGMENTS`] is one: `*.toml`, and not hidden, so
/// that an editor's backups are none. They are read in the order of their
/// names.
pub fn is_fragment(name: &str) -> bool {
    !name.starts_with('.') && name.ends_with(".toml")
}

/// Whether `name` can be the name of a theme's folder.
pub fn is_theme_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// A text as it is written in a TOML file.
pub fn quoted(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for c in text.chars() {
        match c {
            '"' | '\\' => quoted.extend(['\\', c]),
            c if c.is_control() => {
                let _ = write!(quoted, "\\u{:04X}", u32::from(c));
            }
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

fn colour(Rgb(red, green, blue): Rgb) -> String {
    format!("#{red:02x}{green:02x}{blue:02x}")
}

fn word<T: Word + PartialEq>(value: T) -> &'static str {
    T::ALL.iter().find(|(_, meaning)| *meaning == value).map_or("", |(word, _)| word)
}

impl Word for Feedback {
    const ALL: &'static [(&'static str, Self)] = &[("dots", Self::Dots), ("none", Self::None)];
}

impl Word for ShowLayout {
    const ALL: &'static [(&'static str, Self)] =
        &[("auto", Self::Auto), ("always", Self::Always), ("never", Self::Never)];
}

/// Holds nothing: there is only one that can be read.
struct Version;

impl Value for Version {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        match u32::read(value)? {
            VERSION => Ok(Self),
            other => Err(Mistake::new(value, format!("this Mlem reads version {VERSION}, not {other}"))),
        }
    }
}

impl Value for Scale {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        const WANTED: &str = "\"auto\" or a number from 0.5 to 8";
        let number = match value.get_ref() {
            DeValue::String(word) if word == "auto" => return Ok(Self::Auto),
            DeValue::Integer(number) if number.radix() == 10 => number.as_str().parse::<f32>().ok(),
            DeValue::Float(number) => number.as_str().parse().ok(),
            _ => return Err(Mistake::kind(value, WANTED)),
        };
        // Not a number is in no range.
        let number = number.filter(|number| (0.5..=8.0).contains(number));
        number.map(Self::Fixed).ok_or_else(|| Mistake::new(value, format!("expected {WANTED}")))
    }
}

impl Value for Rgb {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        let text = String::read(value)?;
        let parse = || {
            let hex = text.strip_prefix('#').filter(|hex| hex.len() == 6 && hex.is_ascii())?;
            let channel = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok();
            Some(Self(channel(0)?, channel(2)?, channel(4)?))
        };
        parse().ok_or_else(|| Mistake::new(value, format!("expected a colour such as \"#e2e2ea\", not {text:?}")))
    }
}

impl Loose {
    fn read(value: &Spanned<DeValue<'_>>) -> Result<Self, Mistake> {
        let too_big = |_| Mistake::new(value, "this number is too big");
        Ok(match value.get_ref() {
            DeValue::String(text) => Self::Text(text.to_string()),
            DeValue::Integer(number) => {
                let number = i64::from_str_radix(number.as_str(), number.radix()).map_err(too_big)?;
                Self::Number(number as f64)
            }
            DeValue::Float(number) => {
                let number: f64 = number.as_str().parse().map_err(|_| Mistake::new(value, "this is not a number"))?;
                if !number.is_finite() {
                    return Err(Mistake::new(value, "expected a number that is not infinite"));
                }
                Self::Number(number)
            }
            DeValue::Boolean(truth) => Self::Truth(*truth),
            DeValue::Datetime(_) => {
                return Err(Mistake::kind(value, "a string, a number, true or false, a list or a table"));
            }
            DeValue::Array(items) => Self::List(items.iter().map(Self::read).collect::<Result<_, _>>()?),
            DeValue::Table(fields) => Self::Table(
                fields
                    .iter()
                    .map(|(name, value)| Ok((name.get_ref().to_string(), Self::read(value)?)))
                    .collect::<Result<_, Mistake>>()?,
            ),
        })
    }

    /// Every text in it, also in its lists and tables.
    pub fn texts(&self) -> Box<dyn Iterator<Item = &str> + '_> {
        match self {
            Self::Text(text) => Box::new(std::iter::once(text.as_str())),
            Self::List(items) => Box::new(items.iter().flat_map(Self::texts)),
            Self::Table(fields) => Box::new(fields.values().flat_map(Self::texts)),
            Self::Number(_) | Self::Truth(_) => Box::new(std::iter::empty()),
        }
    }

    /// What kind of value it is, for messages: "a string".
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Text(_) => "a string",
            Self::Number(_) => "a number",
            Self::Truth(_) => "true or false",
            Self::List(_) => "a list",
            Self::Table(_) => "a table",
        }
    }

    fn to_toml(&self) -> String {
        match self {
            Self::Text(text) => quoted(text),
            Self::Number(number) => format!("{number:?}"),
            Self::Truth(truth) => truth.to_string(),
            Self::List(items) => format!("[{}]", items.iter().map(Self::to_toml).collect::<Vec<_>>().join(", ")),
            Self::Table(fields) => {
                let fields: Vec<String> =
                    fields.iter().map(|(name, value)| format!("{} = {}", quoted(name), value.to_toml())).collect();
                format!("{{ {} }}", fields.join(", "))
            }
        }
    }
}

#[cfg(test)]
mod tests;
