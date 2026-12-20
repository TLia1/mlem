//! What `mlemd` says, as `ui/mlem.slint` has it.

use std::time::Duration;

use mlem_core::renderer::{OsRelease, Phase, Prompt, PromptKind, View};
use slint::{Image, ModelRc, VecModel};
use slint_interpreter::{Struct, Value};

/// A property of the interface, and how to read it from a [`View`].
type Property = (&'static str, fn(&View) -> Value);

const SINGLE: [Property; 10] = [
    ("phase", |view| phase(view.phase)),
    ("progress", |view| Value::Number(f64::from(view.progress))),
    ("progress-known", |view| view.progress_known.into()),
    ("status", |view| text(&view.status)),
    ("messages", |view| texts(&view.messages)),
    ("details", |view| view.details.into()),
    ("log", |view| texts(&view.log)),
    ("snapshot", |view| view.snapshot.into()),
    ("leaving", |view| view.leaving.into()),
    ("update-progress", |view| Value::Number(f64::from(view.update_progress))),
];

/// The properties of the interface that are not as they were. `now` is
/// `CLOCK_MONOTONIC`, for the time until the question expires.
pub(crate) fn changes(view: &View, before: Option<&(View, Value)>, now: Duration) -> Vec<(&'static str, Value)> {
    let mut changes = Vec::new();
    for (name, get) in SINGLE {
        let value = get(view);
        if before.is_none_or(|(before, _)| get(before) != value) {
            changes.push((name, value));
        }
    }
    let prompt = prompt(view.prompt.as_ref(), now);
    if before.is_none_or(|(_, before)| *before != prompt) {
        changes.push(("prompt", prompt));
    }
    changes
}

/// The prompt as the theme sees it, at `now`.
pub(crate) fn prompt(prompt: Option<&Prompt>, now: Duration) -> Value {
    let none = Prompt {
        kind: PromptKind::Passphrase,
        message: String::new(),
        target: String::new(),
        length: 0,
        shown: String::new(),
        failed: 0,
        checking: false,
        caps_lock: false,
        layout: String::new(),
        expires_at_ms: None,
        waiting: 0,
    };
    let kind = match prompt.map(|prompt| prompt.kind) {
        None => "none",
        Some(PromptKind::Passphrase) => "passphrase",
        Some(PromptKind::RecoveryKey) => "recovery-key",
        Some(PromptKind::Pin) => "pin",
        Some(PromptKind::Touch) => "touch",
        Some(PromptKind::Question) => "question",
    };
    let shown = prompt.unwrap_or(&none);
    // In whole seconds, so that a theme that shows them is drawn once a second.
    let expires = shown.expires_at_ms.map_or(0, |at| {
        let left = Duration::from_millis(at).saturating_sub(now);
        left.as_secs() + u64::from(left.subsec_nanos() > 0)
    });
    Value::Struct(structure([
        ("kind", Value::EnumerationValue("PromptKind".to_owned(), kind.to_owned())),
        ("message", text(&shown.message)),
        ("target", text(&shown.target)),
        ("length", Value::Number(f64::from(shown.length))),
        ("shown", text(&shown.shown)),
        ("failed", Value::Number(f64::from(shown.failed))),
        ("checking", shown.checking.into()),
        ("caps-lock", shown.caps_lock.into()),
        ("layout", text(&shown.layout)),
        ("expires", Value::Number(expires as f64 * 1000.0)),
        ("waiting", Value::Number(f64::from(shown.waiting))),
    ]))
}

pub(crate) fn os(os: &OsRelease) -> Value {
    Value::Struct(structure([
        ("name", text(&os.name)),
        ("pretty-name", text(&os.pretty_name)),
        ("ansi-color", text(&os.ansi_color)),
        ("version-id", text(&os.version_id)),
    ]))
}

/// The bridge frame for the theme: `rect` in logical pixels.
pub(crate) fn bridge(colour: [u8; 3], image: Option<Image>, rect: [f32; 4]) -> Value {
    let [red, green, blue] = colour;
    let [x, y, width, height] = rect.map(f64::from);
    let area = structure([
        ("x", Value::Number(x)),
        ("y", Value::Number(y)),
        ("width", Value::Number(width)),
        ("height", Value::Number(height)),
    ]);
    Value::Struct(structure([
        ("color", Value::Brush(slint::Brush::SolidColor(slint::Color::from_rgb_u8(red, green, blue)))),
        ("has-image", image.is_some().into()),
        ("image", Value::Image(image.unwrap_or_default())),
        ("rect", Value::Struct(area)),
    ]))
}

pub(crate) fn monitor(width: f32, height: f32, scale: f32, primary: bool) -> Value {
    Value::Struct(structure([
        ("width", Value::Number(f64::from(width))),
        ("height", Value::Number(f64::from(height))),
        ("scale", Value::Number(f64::from(scale))),
        ("rotation", Value::Number(0.0)),
        ("primary", primary.into()),
    ]))
}

fn phase(phase: Phase) -> Value {
    let name = match phase {
        Phase::Boot => "boot",
        Phase::Shutdown => "shutdown",
        Phase::Reboot => "reboot",
        Phase::Update => "update",
        Phase::FirmwareUpdate => "firmware-update",
    };
    Value::EnumerationValue("Phase".to_owned(), name.to_owned())
}

fn text(text: &str) -> Value {
    Value::String(text.into())
}

fn texts(texts: &[String]) -> Value {
    let items: Vec<Value> = texts.iter().map(|item| text(item)).collect();
    Value::Model(ModelRc::new(VecModel::from(items)))
}

fn structure<const N: usize>(fields: [(&str, Value); N]) -> Struct {
    fields.into_iter().map(|(name, value)| (name.to_owned(), value)).collect()
}
