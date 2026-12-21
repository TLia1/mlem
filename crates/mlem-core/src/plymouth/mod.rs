//! Plymouth's protocol (docs/design/compatibility.md, "The socket"), as
//! systemd 262, the `plymouth` command and Plymouth 26 speak it on the
//! abstract socket `/org/freedesktop/plymouthd`. `tests/recordings/plymouth`
//! has a boot's worth of it, byte for byte, and the tests replay it.
//!
//! ```text
//! request    TYPE 0                       P\0
//!            TYPE 2 LENGTH ARGUMENT 0     U\x02\x0fsysusr.mount\0
//! answer     6 | 21 | 5                   ACK, NAK, no answer
//!            2 SIZE TEXT                  an answer: SIZE is 4 bytes, little-endian
//!            9 SIZE TEXT 0 TEXT 0 …       several answers, each with a NUL
//! ```
//!
//! LENGTH is one byte and counts the NUL, so an argument has at most 254
//! bytes. A request is therefore never longer than 258 bytes.

pub mod client;
#[cfg(test)]
mod tests;

/// `PLY_BOOT_PROTOCOL_TRIMMED_ABSTRACT_SOCKET_PATH`: the name of the
/// abstract socket, without the NUL in front.
pub const SOCKET: &[u8] = b"/org/freedesktop/plymouthd";

/// `mlemd --try`'s instead, so that the system's splash, or its `plymouth`
/// commands, have nothing to do with it (docs/design/themes.md, "Previewing").
pub const TRY_SOCKET: &[u8] = b"/org/freedesktop/plymouthd/mlem-try";

/// The most bytes of an argument: its length is a byte that counts the NUL.
pub const MAX_ARGUMENT: usize = 254;

/// The longest request there can be.
pub const MAX_REQUEST: usize = 3 + MAX_ARGUMENT + 1;

/// What a client asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// `P`: is anybody there?
    Ping,
    /// `U`: a unit that PID 1 starts, or `plymouth update --status=`.
    Update(String),
    /// `C`: the phase changes.
    ChangeMode(Mode),
    /// `u`: an offline update's progress, in percent.
    SystemUpdate(u32),
    /// `S`: the root can be written to (`--sysinit`, `update-root-fs --read-write`).
    SystemInitialized,
    /// `D`: a display manager takes over; let go of the display, keep the picture.
    Deactivate,
    /// `r`: the display manager failed; take the display back.
    Reactivate,
    /// `Q`: leave. `retain` keeps the picture on screen (`--retain-splash`).
    Quit { retain: bool },
    /// `l`: read the theme again.
    Reload,
    /// `*`: a password, with this prompt.
    Password(String),
    /// `c`: the passwords typed so far.
    CachedPassword,
    /// `W`: a question whose answer is shown as it is typed.
    Question(String),
    /// `M`.
    ShowMessage(String),
    /// `m`.
    HideMessage(String),
    /// `K`: tell when one of these keys is pressed.
    Keystroke(String),
    /// `L`.
    KeystrokeRemove(String),
    /// `A`.
    PauseProgress,
    /// `a`.
    UnpauseProgress,
    /// `$`.
    ShowSplash,
    /// `H`: let the console be seen, for an emergency shell.
    HideSplash,
    /// `R`: the root changes to this folder.
    NewRoot(String),
    /// `V`: does the splash hold a VT that is in front?
    HasActiveVt,
    /// `!`: something went wrong in the boot.
    Error,
    /// A type that Plymouth 26 does not know either, with its argument.
    Unknown(u8, Option<Vec<u8>>),
}

/// The phases of `plymouth change-mode`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    BootUp,
    Shutdown,
    Reboot,
    Updates,
    SystemUpgrade,
    FirmwareUpgrade,
    SystemReset,
    Other(String),
}

impl Mode {
    const NAMES: [(&'static str, Self); 7] = [
        ("boot-up", Self::BootUp),
        ("shutdown", Self::Shutdown),
        ("reboot", Self::Reboot),
        ("updates", Self::Updates),
        ("system-upgrade", Self::SystemUpgrade),
        ("firmware-upgrade", Self::FirmwareUpgrade),
        ("system-reset", Self::SystemReset),
    ];

    pub fn from_name(name: &str) -> Self {
        Self::NAMES
            .iter()
            .find(|(known, _)| *known == name)
            .map_or_else(|| Self::Other(name.to_owned()), |(_, mode)| mode.clone())
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Other(name) => name,
            known => Self::NAMES.iter().find(|(_, mode)| mode == known).map_or("", |(name, _)| name),
        }
    }
}

/// What the daemon answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Ack,
    Nak,
    /// The splash cannot ask: the client should ask some other way.
    NoAnswer,
    /// What was typed. Built by `mlemd` from the passphrase's own buffer,
    /// never through this type: see [`answer_header`].
    Text(Vec<u8>),
    /// Every cached password, each without its NUL.
    Several(Vec<Vec<u8>>),
}

pub const ACK: u8 = 6;
pub const NAK: u8 = 21;
pub const NO_ANSWER: u8 = 5;
pub const ANSWER: u8 = 2;
pub const SEVERAL: u8 = 9;

/// Why bytes are not a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// The byte after the type is neither 0 nor 2.
    Framing(u8),
    /// An argument of length 0, which has no room for its NUL.
    EmptyArgument,
    /// The argument does not end with a NUL.
    NoNul,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Framing(byte) => write!(f, "a request's second byte is {byte}, neither 0 nor 2"),
            Self::EmptyArgument => write!(f, "an argument's length is 0"),
            Self::NoNul => write!(f, "an argument does not end with a NUL"),
        }
    }
}

impl Request {
    /// The request's type byte.
    pub fn kind(&self) -> u8 {
        match self {
            Self::Ping => b'P',
            Self::Update(_) => b'U',
            Self::ChangeMode(_) => b'C',
            Self::SystemUpdate(_) => b'u',
            Self::SystemInitialized => b'S',
            Self::Deactivate => b'D',
            Self::Reactivate => b'r',
            Self::Quit { .. } => b'Q',
            Self::Reload => b'l',
            Self::Password(_) => b'*',
            Self::CachedPassword => b'c',
            Self::Question(_) => b'W',
            Self::ShowMessage(_) => b'M',
            Self::HideMessage(_) => b'm',
            Self::Keystroke(_) => b'K',
            Self::KeystrokeRemove(_) => b'L',
            Self::PauseProgress => b'A',
            Self::UnpauseProgress => b'a',
            Self::ShowSplash => b'$',
            Self::HideSplash => b'H',
            Self::NewRoot(_) => b'R',
            Self::HasActiveVt => b'V',
            Self::Error => b'!',
            Self::Unknown(kind, _) => *kind,
        }
    }

    /// The request from its type and argument, without the NUL.
    fn from_parts(kind: u8, argument: Option<&[u8]>) -> Self {
        let text = || argument.map(|bytes| String::from_utf8_lossy(bytes).into_owned()).unwrap_or_default();
        match kind {
            b'P' => Self::Ping,
            b'U' => Self::Update(text()),
            b'C' => Self::ChangeMode(Mode::from_name(&text())),
            // Plymouth's client sends the number as text; anything else is 0.
            b'u' => Self::SystemUpdate(text().trim().parse::<u32>().unwrap_or(0).min(100)),
            b'S' => Self::SystemInitialized,
            b'D' => Self::Deactivate,
            b'r' => Self::Reactivate,
            // `Q\x02\x02\x01\0` with --retain-splash, `Q\x02\x01\0` without,
            // and `Q\0` from agetty *(VM)*.
            b'Q' => Self::Quit { retain: argument.and_then(|bytes| bytes.first()).is_some_and(|byte| *byte != 0) },
            b'l' => Self::Reload,
            b'*' => Self::Password(text()),
            b'c' => Self::CachedPassword,
            b'W' => Self::Question(text()),
            b'M' => Self::ShowMessage(text()),
            b'm' => Self::HideMessage(text()),
            b'K' => Self::Keystroke(text()),
            b'L' => Self::KeystrokeRemove(text()),
            b'A' => Self::PauseProgress,
            b'a' => Self::UnpauseProgress,
            b'$' => Self::ShowSplash,
            b'H' => Self::HideSplash,
            b'R' => Self::NewRoot(text()),
            b'V' => Self::HasActiveVt,
            b'!' => Self::Error,
            other => Self::Unknown(other, argument.map(<[u8]>::to_vec)),
        }
    }

    /// The argument the request is sent with, if any, without its NUL.
    fn argument(&self) -> Option<Vec<u8>> {
        match self {
            Self::Update(text)
            | Self::Password(text)
            | Self::Question(text)
            | Self::ShowMessage(text)
            | Self::HideMessage(text)
            | Self::Keystroke(text)
            | Self::KeystrokeRemove(text)
            | Self::NewRoot(text) => Some(text.as_bytes().to_vec()),
            Self::ChangeMode(mode) => Some(mode.name().as_bytes().to_vec()),
            Self::SystemUpdate(percent) => Some(percent.to_string().into_bytes()),
            Self::Quit { retain } => Some(if *retain { vec![1] } else { Vec::new() }),
            Self::Unknown(_, argument) => argument.clone(),
            _ => None,
        }
    }

    /// The bytes that Plymouth's client sends for it. None if the argument
    /// is longer than [`MAX_ARGUMENT`] bytes, or holds a NUL: Plymouth's
    /// client does not send those either.
    pub fn encode(&self) -> Option<Vec<u8>> {
        let mut bytes = vec![self.kind()];
        match self.argument() {
            None => bytes.push(0),
            Some(argument) => {
                if argument.len() > MAX_ARGUMENT || argument.contains(&0) {
                    return None;
                }
                bytes.push(2);
                bytes.push(u8::try_from(argument.len() + 1).ok()?);
                bytes.extend_from_slice(&argument);
                bytes.push(0);
            }
        }
        Some(bytes)
    }

    /// Who may hear about it in the log. A prompt's text is not a secret;
    /// nothing a request carries is.
    pub fn describe(&self) -> String {
        match self {
            Self::Unknown(kind, _) => format!("an unknown request {:?}", char::from(*kind)),
            request => format!("{request:?}"),
        }
    }
}

/// Reads requests from a connection, however its bytes come: several in
/// one read (systemd sends `M` and `A` together), or one cut in two.
#[derive(Debug, Default)]
pub struct Reader {
    bytes: Vec<u8>,
}

impl Reader {
    /// Takes what was read. Nothing is kept beyond one unfinished request.
    pub fn push(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    /// The next whole request, if there is one. After a problem the
    /// connection is of no more use, as with Plymouth, which closes it.
    pub fn next_request(&mut self) -> Option<Result<Request, Problem>> {
        let (request, used) = match self.bytes.as_slice() {
            [] | [_] => return None,
            [kind, 0, ..] => (Ok(Request::from_parts(*kind, None)), 2),
            [_, 2] => return None,
            [_, 2, 0, ..] => (Err(Problem::EmptyArgument), self.bytes.len()),
            [kind, 2, length, rest @ ..] => {
                let length = usize::from(*length);
                let argument = rest.get(..length)?;
                match argument.split_last() {
                    Some((0, text)) => (Ok(Request::from_parts(*kind, Some(text))), 3 + length),
                    _ => (Err(Problem::NoNul), self.bytes.len()),
                }
            }
            [_, other, ..] => (Err(Problem::Framing(*other)), self.bytes.len()),
        };
        self.bytes.drain(..used);
        Some(request)
    }
}

impl Answer {
    /// The bytes of a short answer. A text's are [`answer_header`] and the text.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Ack => vec![ACK],
            Self::Nak => vec![NAK],
            Self::NoAnswer => vec![NO_ANSWER],
            Self::Text(text) => [answer_header(text.len()).as_slice(), text].concat(),
            Self::Several(texts) => {
                let joined: Vec<u8> = texts.iter().flat_map(|text| text.iter().copied().chain([0])).collect();
                let size = u32::try_from(joined.len()).unwrap_or(u32::MAX);
                [&[SEVERAL][..], &size.to_le_bytes(), &joined].concat()
            }
        }
    }
}

/// What comes before an answer of `len` bytes: `mlemd` sends it, then the
/// passphrase from its own buffer, so that there is no copy to wipe.
pub fn answer_header(len: usize) -> [u8; 5] {
    let size = u32::try_from(len).unwrap_or(u32::MAX).to_le_bytes();
    [ANSWER, size[0], size[1], size[2], size[3]]
}

/// Reads an answer from the start of `bytes`: the answer and how many
/// bytes it took, or None while it is not all there.
pub fn decode_answer(bytes: &[u8]) -> Option<Result<(Answer, usize), u8>> {
    let sized = |bytes: &[u8]| -> Option<(Vec<u8>, usize)> {
        let size: [u8; 4] = bytes.get(1..5)?.try_into().ok()?;
        let size = usize::try_from(u32::from_le_bytes(size)).ok()?;
        Some((bytes.get(5..5usize.checked_add(size)?)?.to_vec(), 5 + size))
    };
    Some(match *bytes.first()? {
        ACK => Ok((Answer::Ack, 1)),
        NAK => Ok((Answer::Nak, 1)),
        NO_ANSWER => Ok((Answer::NoAnswer, 1)),
        ANSWER => {
            let (text, used) = sized(bytes)?;
            Ok((Answer::Text(text), used))
        }
        SEVERAL => {
            let (joined, used) = sized(bytes)?;
            let mut texts: Vec<Vec<u8>> = joined.split(|byte| *byte == 0).map(<[u8]>::to_vec).collect();
            // The last NUL ends the last answer; it does not begin another.
            if joined.last() == Some(&0) {
                texts.pop();
            }
            Ok((Answer::Several(texts), used))
        }
        other => Err(other),
    })
}
