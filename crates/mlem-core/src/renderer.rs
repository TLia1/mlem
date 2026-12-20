//! What `mlemd` and the renderer say to each other
//! (docs/design/architecture.md, "Messages").
//!
//! Each value is one datagram on a `SOCK_SEQPACKET` socket pair, encoded
//! with `postcard`. The memory files of the outputs travel beside
//! [`ToRenderer::Outputs`], in the same order as its list.
//!
//! [`View`] is everything a theme can know. It has a field for the number
//! of characters typed, and none that could hold them, except
//! [`Prompt::shown`] for a question whose answer may be shown: that is the
//! rule that keeps the passphrase out of the renderer, kept by the type
//! (docs/design/security.md, "The secret").

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::ask::Kind;
use crate::config::Loose;
use crate::plain::Rgb;
use crate::splash::{self, Time};

/// The first message carries it: `mlemd` and the renderer come from the
/// same package, and refuse each other otherwise.
pub const VERSION: u32 = 1;

/// The longest encoded message. A view with eight messages of a unit and
/// a long question fits many times.
pub const MAX_LEN: usize = 64 * 1024;

/// The most outputs, and the most rectangles a frame says changed: more
/// are one, the whole picture.
pub const MAX_OUTPUTS: usize = 16;
pub const MAX_RECTS: usize = 64;

/// The renderer's descriptors, as `mlemd` starts it: the socket, then the
/// bundle. Nothing else is open.
pub const SOCKET_FD: i32 = 3;
pub const BUNDLE_FD: i32 = 4;

/// Encodes `message`. None if it is longer than [`MAX_LEN`].
pub fn encode<T: Serialize>(message: &T) -> Option<Vec<u8>> {
    postcard::to_stdvec(message).ok().filter(|bytes| bytes.len() <= MAX_LEN)
}

/// Decodes one message, which must be all of `bytes`.
pub fn decode<T: for<'de> Deserialize<'de>>(bytes: &[u8]) -> Result<T, Malformed> {
    match postcard::take_from_bytes(bytes) {
        Ok((message, [])) => Ok(message),
        _ => Err(Malformed),
    }
}

/// The message is too long, or is none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed;

impl fmt::Display for Malformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("malformed message")
    }
}

impl std::error::Error for Malformed {}

/// `mlemd` to the renderer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ToRenderer {
    /// The first message.
    Hello(Hello),
    /// Every output there is now, each with its memory file. One that is
    /// not in the list any more has gone.
    Outputs(Vec<Output>),
    /// What the theme may know, whenever it changes.
    State(View),
    /// The last frame drawn for this output is on screen: the next one may
    /// be drawn when it is due.
    Shown {
        output: u32,
    },
    Ping,
}

/// The renderer to `mlemd`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FromRenderer {
    /// The theme compiled, or the default theme did: its frames follow.
    Ready,
    /// These rectangles of the output's memory file changed. `entering`:
    /// the frame is part of the theme's entry, which only shows over the
    /// bridge frame.
    Drawn {
        output: u32,
        damage: Vec<Rect>,
        entering: bool,
    },
    /// For the journal: what is wrong with the theme, or with the renderer.
    Problem(String),
    Alive,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    pub version: u32,
    /// The theme in the bundle, or [`crate::config::theme::DEFAULT`] for
    /// the one that is part of the renderer.
    pub theme: String,
    /// `[theme_options]` of `mlem.toml`.
    pub options: Vec<(String, Loose)>,
    /// Milliseconds of the bridge frame alone before the theme comes in,
    /// unless a prompt comes first (`splash.show_after`).
    pub show_after_ms: u32,
    /// The theme comes in with its entry. A renderer started again after
    /// one that failed shows the theme as it is after its entry, at once.
    pub entry: bool,
    /// Milliseconds a theme waits on `simpledrm` for the real driver, unless
    /// a prompt comes first (`display.gpu_wait`).
    pub gpu_wait_ms: u32,
    pub os: OsRelease,
}

/// An output, as the theme sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Output {
    pub id: u32,
    pub width: u32,
    pub height: u32,
    /// Pixels from one row of the memory file to the next.
    pub stride: u32,
    /// Physical pixels in one of the theme's.
    pub scale: f32,
    pub primary: bool,
    /// It is `simpledrm`'s: the theme comes in once the real driver has
    /// taken over, or after `gpu_wait_ms`, or for a prompt
    /// (docs/design/handoff.md, "From the kernel to Mlem").
    pub simple: bool,
    pub bridge: BridgeView,
}

/// The bridge frame on an output: its memory file holds it when it comes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BridgeView {
    pub colour: [u8; 3],
    /// Where its picture is, in physical pixels.
    pub picture: Option<Rect>,
}

/// A rectangle of an output, in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    /// The part of it inside a picture of `width` by `height`, if any.
    pub fn clipped(self, width: u32, height: u32) -> Option<Self> {
        let right = self.x.saturating_add(self.width).min(width);
        let bottom = self.y.saturating_add(self.height).min(height);
        (self.x < right && self.y < bottom).then(|| Self {
            x: self.x,
            y: self.y,
            width: right - self.x,
            height: bottom - self.y,
        })
    }
}

/// What the theme may know: `@mlem`'s `Mlem` global (docs/design/themes.md,
/// "The @mlem interface"). M4 filled the prompt and the messages; M5 the
/// phase, progress, the status, the details view and an update's progress.
/// The farewell (`leaving`) and `snapshot` are not used yet.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct View {
    pub phase: Phase,
    pub progress: f32,
    pub progress_known: bool,
    pub status: String,
    pub messages: Vec<String>,
    pub prompt: Option<Prompt>,
    pub details: bool,
    /// What the details view shows, newest last (M5).
    pub log: Vec<String>,
    pub snapshot: bool,
    pub leaving: bool,
    pub update_progress: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Phase {
    #[default]
    Boot,
    Shutdown,
    Reboot,
    Update,
    FirmwareUpdate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PromptKind {
    Passphrase,
    RecoveryKey,
    Pin,
    /// A security token waits to be touched: nothing is typed.
    Touch,
    /// Anything else, whose answer may be shown.
    Question,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prompt {
    pub kind: PromptKind,
    /// systemd's question.
    pub message: String,
    /// The disk's name, or empty.
    pub target: String,
    /// Characters typed so far: never what they are.
    pub length: u32,
    /// What was typed, only for a question whose answer may be shown.
    pub shown: String,
    pub failed: u32,
    /// The answer has gone to systemd, which is checking it.
    pub checking: bool,
    pub caps_lock: bool,
    /// The layout's short name, when there is more than one.
    pub layout: String,
    /// When the question expires, in ms on `CLOCK_MONOTONIC`.
    pub expires_at_ms: Option<u64>,
    /// Further requests behind this one.
    pub waiting: u32,
}

/// From `/etc/os-release`, for themes that name the system.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OsRelease {
    pub name: String,
    pub pretty_name: String,
    pub ansi_color: String,
    pub version_id: String,
}

impl OsRelease {
    /// From the text of `os-release`.
    pub fn read(text: &str) -> Self {
        let get = |key| crate::env_file::get(text, key).unwrap_or_default();
        Self {
            name: get("NAME"),
            pretty_name: get("PRETTY_NAME"),
            ansi_color: get("ANSI_COLOR"),
            version_id: get("VERSION_ID"),
        }
    }
}

/// The state machine's view as the theme gets it. `shown` is what was
/// typed, and is only used for a question whose answer may be shown.
pub fn view(view: &splash::View, shown: &str) -> View {
    View {
        phase: view.phase,
        progress: view.progress.unwrap_or_default(),
        progress_known: view.progress.is_some(),
        status: view.status.clone(),
        details: view.details,
        log: view.log.clone(),
        update_progress: view.update_progress,
        messages: view.messages.clone(),
        prompt: view.prompt.as_ref().map(|prompt| Prompt {
            kind: match prompt.kind {
                Kind::Passphrase => PromptKind::Passphrase,
                Kind::RecoveryKey => PromptKind::RecoveryKey,
                Kind::Pin => PromptKind::Pin,
                Kind::Question => PromptKind::Question,
                Kind::Touch => PromptKind::Touch,
            },
            message: prompt.message.clone(),
            target: prompt.target.clone().unwrap_or_default(),
            length: prompt.length,
            shown: if prompt.echo { shown.to_owned() } else { String::new() },
            failed: prompt.failed,
            checking: prompt.checking,
            caps_lock: prompt.caps_lock,
            layout: prompt.layout.clone().unwrap_or_default(),
            expires_at_ms: prompt.not_after.map(|Time(at)| at.as_millis() as u64),
            waiting: prompt.waiting,
        }),
        snapshot: false,
        leaving: false,
    }
}

impl From<Rgb> for BridgeView {
    fn from(Rgb(red, green, blue): Rgb) -> Self {
        Self { colour: [red, green, blue], picture: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_sent_is_what_arrives() {
        let view = View {
            messages: vec!["Checking disks".into()],
            prompt: Some(Prompt {
                kind: PromptKind::Passphrase,
                message: "Please enter passphrase for disk root".into(),
                target: "root".into(),
                length: 4,
                shown: String::new(),
                failed: 1,
                checking: false,
                caps_lock: true,
                layout: "fr".into(),
                expires_at_ms: Some(12_000),
                waiting: 1,
            }),
            ..View::default()
        };
        for message in [
            ToRenderer::State(view),
            ToRenderer::Hello(Hello {
                version: VERSION,
                theme: "default".into(),
                options: vec![("accent".into(), Loose::Text("#89b4fa".into()))],
                show_after_ms: 0,
                entry: true,
                gpu_wait_ms: 3000,
                os: OsRelease::read("NAME=Arch\nPRETTY_NAME=\"Arch Linux\"\n"),
            }),
            ToRenderer::Shown { output: 3 },
        ] {
            assert_eq!(decode::<ToRenderer>(&encode(&message).unwrap()), Ok(message));
        }
        let drawn =
            FromRenderer::Drawn { output: 1, damage: vec![Rect { x: 1, y: 2, width: 3, height: 4 }], entering: true };
        assert_eq!(decode::<FromRenderer>(&encode(&drawn).unwrap()), Ok(drawn));
        assert_eq!(decode::<FromRenderer>(&[]), Err(Malformed));
        let mut long = encode(&FromRenderer::Alive).unwrap();
        long.push(0);
        assert_eq!(decode::<FromRenderer>(&long), Err(Malformed), "nothing may follow");
        assert_eq!(encode(&FromRenderer::Problem("x".repeat(MAX_LEN))), None);
    }

    #[test]
    fn rectangles_stay_inside() {
        let rect = Rect { x: 10, y: 10, width: 100, height: u32::MAX };
        assert_eq!(rect.clipped(50, 40), Some(Rect { x: 10, y: 10, width: 40, height: 30 }));
        assert_eq!(rect.clipped(10, 40), None);
    }
}
