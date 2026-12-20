//! systemd's password requests: the `ask.*` files in
//! `/run/systemd/ask-password` (docs/design/unlocking.md, "How systemd asks",
//! and systemd's [password agents](https://systemd.io/PASSWORD_AGENTS/)).
//!
//! ```text
//! [Ask]
//! PID=312
//! Socket=/run/systemd/ask-password/sck.5f1b6a2c94e6e3a1
//! AcceptCached=1
//! Echo=0
//! NotAfter=0
//! Message=Please enter passphrase for disk mlem-vm (root):
//! Id=cryptsetup:/dev/disk/by-uuid/6d6c656d-766d-4000-8000-0000726f6f74
//! ```
//!
//! systemd writes `Message=` and `Id=` with C escapes (`cescape`): a byte
//! outside ASCII is `\303` and the like.

use std::time::Duration;

use crate::splash::Time;

/// Larger files are not read (docs/design/unlocking.md).
pub const LIMIT: usize = 16 * 1024;

/// The folder of the requests. An answer goes to a socket in it and nowhere else.
pub const FOLDER: &str = "/run/systemd/ask-password";

/// A request for a passphrase, as systemd wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// The ask file's name, `ask.XXXX`: what the request is known by while it lasts.
    pub file: String,
    /// The name of the socket that takes the answer, in [`FOLDER`].
    pub socket: String,
    /// systemd's question, unescaped.
    pub message: String,
    /// Who asks and for what, such as `cryptsetup:/dev/vda`. Empty if not given.
    pub id: String,
    pub kind: Kind,
    /// The disk's name, as the question gives it: `mlem-vm (root)`.
    pub target: Option<String>,
    /// What is typed may be shown.
    pub echo: bool,
    /// When the question expires, on `CLOCK_MONOTONIC`.
    pub not_after: Option<Time>,
    /// systemd would take a passphrase from its cache instead.
    pub accept_cached: bool,
    /// The process that asks, for the log.
    pub pid: Option<u32>,
}

/// What is asked for (docs/design/unlocking.md, "Kinds of questions").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Passphrase,
    RecoveryKey,
    Pin,
    /// Anything else with `Echo` set: what is typed is shown.
    Question,
    /// A security token waits to be touched, and nothing is typed. It is
    /// never a request: systemd-cryptsetup says it as a Plymouth message,
    /// which the state machine shows as this prompt (M5).
    Touch,
}

/// Why a file is not a request Mlem answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    NoAskSection,
    NoSocket,
    /// The answer would go somewhere else than the folder of the requests.
    SocketElsewhere(String),
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoAskSection => write!(f, "there is no [Ask] section"),
            Self::NoSocket => write!(f, "it names no socket"),
            Self::SocketElsewhere(socket) => write!(f, "its socket {socket:?} is not in {FOLDER}"),
        }
    }
}

/// Reads the ask file called `file`.
pub fn parse(file: &str, bytes: &[u8]) -> Result<Request, Problem> {
    let text = String::from_utf8_lossy(bytes);
    let mut in_ask = false;
    let mut found_ask = false;
    let mut request = Request {
        file: file.to_owned(),
        socket: String::new(),
        message: String::new(),
        id: String::new(),
        kind: Kind::Passphrase,
        target: None,
        echo: false,
        not_after: None,
        accept_cached: false,
        pid: None,
    };
    let mut socket = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(section) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            in_ask = section == "Ask";
            found_ask |= in_ask;
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        if !in_ask {
            continue;
        }
        let value = value.trim();
        match key.trim() {
            "Socket" => socket = Some(value.to_owned()),
            "Message" => request.message = unescape(value),
            "Id" => request.id = unescape(value),
            "Echo" => request.echo = boolean(value),
            "AcceptCached" => request.accept_cached = boolean(value),
            "PID" => request.pid = value.parse().ok(),
            "NotAfter" => {
                request.not_after =
                    value.parse::<u64>().ok().filter(|usec| *usec > 0).map(|usec| Time(Duration::from_micros(usec)));
            }
            _ => {}
        }
    }
    if !found_ask {
        return Err(Problem::NoAskSection);
    }
    let socket = socket.ok_or(Problem::NoSocket)?;
    request.socket = socket_name(&socket).ok_or(Problem::SocketElsewhere(socket.clone()))?.to_owned();
    request.kind = kind(&request.message, request.echo);
    request.target = target(&request.message);
    Ok(request)
}

/// `sck.XXXX` for `/run/systemd/ask-password/sck.XXXX`: a plain name in the
/// folder, or nothing. systemd-cryptsetup 262 writes the path with two
/// slashes, `/run/systemd/ask-password//sck.XXXX` *(VM)*: any number is one.
fn socket_name(path: &str) -> Option<&str> {
    let rest = path.strip_prefix(FOLDER)?;
    let name = rest.trim_start_matches('/');
    (name.len() < rest.len() && !name.is_empty() && !name.contains('/') && name != "." && name != "..").then_some(name)
}

/// systemd-cryptsetup 262 asks `Please enter %s for disk %s:`, with
/// "passphrase", "recovery key" or "passphrase or recovery key", and
/// `Please enter TPM2 PIN:`, `Please enter LUKS2 token PIN:` or
/// `Please enter security token PIN:` for a token. An unknown question is
/// a passphrase: that is never wrong, only less helpful.
fn kind(message: &str, echo: bool) -> Kind {
    if echo {
        return Kind::Question;
    }
    if message.split(|c: char| !c.is_alphanumeric()).any(|word| word == "PIN") {
        return Kind::Pin;
    }
    let lower = message.to_lowercase();
    if lower.contains("recovery key") && !lower.contains("passphrase") {
        return Kind::RecoveryKey;
    }
    Kind::Passphrase
}

/// The disk's name in `Please enter … for disk NAME:`.
fn target(message: &str) -> Option<String> {
    let (_, rest) = message.split_once(" for disk ")?;
    let rest = rest.trim_end();
    let name = rest.strip_suffix(" (verification):").or_else(|| rest.strip_suffix(':'))?.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// systemd's `parse_boolean`.
fn boolean(value: &str) -> bool {
    matches!(value.to_ascii_lowercase().as_str(), "1" | "yes" | "y" | "true" | "t" | "on")
}

/// Undoes systemd's `cescape`: `\n`, `\\`, `\"`, octal `\303`, hex `\xc3`.
/// Bytes that are not UTF-8 become U+FFFD.
fn unescape(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' || i + 1 == bytes.len() {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        let next = bytes[i + 1];
        let simple = match next {
            b'a' => Some(0x07),
            b'b' => Some(0x08),
            b'f' => Some(0x0c),
            b'n' => Some(b'\n'),
            b'r' => Some(b'\r'),
            b't' => Some(b'\t'),
            b'v' => Some(0x0b),
            b'\\' | b'"' | b'\'' => Some(next),
            _ => None,
        };
        if let Some(byte) = simple {
            out.push(byte);
            i += 2;
            continue;
        }
        let digits = |start: usize, count: usize, radix: u32| {
            let digits = bytes.get(start..start + count)?;
            u8::from_str_radix(std::str::from_utf8(digits).ok()?, radix).ok()
        };
        if next == b'x'
            && let Some(byte) = digits(i + 2, 2, 16)
        {
            out.push(byte);
            i += 4;
        } else if let Some(byte) = digits(i + 1, 3, 8) {
            out.push(byte);
            i += 4;
        } else {
            out.push(b'\\');
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What systemd 262 wrote in the test VM (tests/recordings): its
    /// systemd-cryptsetup for the encrypted root, first and after a wrong
    /// passphrase, and with `rd.luks.options=timeout=8s`, and
    /// `systemd-ask-password` in the real root. From M5, the real root's
    /// systemd-cryptsetup for a disk whose TPM failed, which has only a
    /// recovery key left (`token`).
    const PASSPHRASE: &[u8] = include_bytes!("../../../tests/recordings/ask-passphrase");
    const AGAIN: &[u8] = include_bytes!("../../../tests/recordings/ask-passphrase-again");
    const TIMEOUT: &[u8] = include_bytes!("../../../tests/recordings/ask-timeout");
    const QUESTION: &[u8] = include_bytes!("../../../tests/recordings/ask-question");
    const RECOVERY_KEY: &[u8] = include_bytes!("../../../tests/recordings/ask-recovery-key");

    #[test]
    fn reads_a_recovery_key_s_request() {
        let request = parse("ask.3449312535102742509", RECOVERY_KEY).unwrap();
        assert_eq!(request.kind, Kind::RecoveryKey);
        assert_eq!(request.message, "Please enter recovery key for disk moved:");
        assert_eq!(request.target.as_deref(), Some("moved"));
        // The root's passphrase, kept in the keyring, was tried first.
        assert!(!request.accept_cached);
    }

    #[test]
    fn reads_what_systemd_cryptsetup_writes() {
        let request = parse("ask.5235674429022310445", PASSPHRASE).unwrap();
        assert_eq!(request.file, "ask.5235674429022310445");
        assert_eq!(request.socket, "sck.1071b3e3534362a8");
        assert_eq!(request.kind, Kind::Passphrase);
        assert_eq!(request.message, "Please enter passphrase for disk root:");
        assert_eq!(request.target.as_deref(), Some("root"));
        assert_eq!(request.id, "cryptsetup:/dev/disk/by-uuid/6d6c656d-766d-4000-8000-0000726f6f74");
        assert_eq!(
            (request.echo, request.accept_cached, request.not_after, request.pid),
            (false, true, None, Some(134))
        );

        // The same question, the same Id, after a wrong answer: only the
        // cache is no longer good enough.
        let again = parse("ask.6501869917009783488", AGAIN).unwrap();
        assert_eq!((again.id, again.accept_cached), (request.id, false));
    }

    #[test]
    fn reads_a_time_limit_and_a_plain_question() {
        let request = parse("ask.7290265778606751043", TIMEOUT).unwrap();
        assert_eq!(request.not_after, Some(Time(Duration::from_micros(8_802_268))));
        let question = parse("ask.7842000118292374867", QUESTION).unwrap();
        assert_eq!(question.kind, Kind::Passphrase);
        assert_eq!(question.message, "A question from the real root:");
        assert_eq!((question.target, question.id.as_str()), (None, "mlem-vm:switch-root"));
        assert!(question.not_after.is_some());
    }

    #[test]
    fn reads_every_field() {
        let file = b"[Ask]\nPID=12\nSocket=/run/systemd/ask-password/sck.1\nAcceptCached=yes\nEcho=0\n\
            NotAfter=5000000\nMessage=Please enter recovery key for disk data\\040\\303\\251t\\303\\251:\n\
            Id=cryptsetup:/dev/vdb\n[Other]\nEcho=1\n";
        let request = parse("ask.1", file).unwrap();
        assert_eq!(
            request,
            Request {
                file: "ask.1".into(),
                socket: "sck.1".into(),
                message: "Please enter recovery key for disk data été:".into(),
                id: "cryptsetup:/dev/vdb".into(),
                kind: Kind::RecoveryKey,
                target: Some("data été".into()),
                echo: false,
                not_after: Some(Time(Duration::from_secs(5))),
                accept_cached: true,
                pid: Some(12),
            }
        );
    }

    #[test]
    fn tells_the_kinds_apart() {
        assert_eq!(kind("Please enter passphrase or recovery key for disk root:", false), Kind::Passphrase);
        assert_eq!(kind("Please enter recovery key for disk root:", false), Kind::RecoveryKey);
        assert_eq!(kind("Please enter TPM2 PIN:", false), Kind::Pin);
        assert_eq!(kind("Please enter security token PIN:", false), Kind::Pin);
        assert_eq!(kind("Spinning disk?", false), Kind::Passphrase);
        assert_eq!(kind("Your name?", true), Kind::Question);
        assert_eq!(target("Please enter passphrase for disk root (verification):").as_deref(), Some("root"));
        assert_eq!(target("Please enter TPM2 PIN:"), None);
    }

    #[test]
    fn answers_go_to_the_folder_only() {
        let ask = |socket: &str| parse("ask.1", format!("[Ask]\nSocket={socket}\n").as_bytes());
        assert_eq!(ask("/run/systemd/ask-password/sck.2").unwrap().socket, "sck.2");
        assert_eq!(ask("/run/systemd/ask-password//sck.2").unwrap().socket, "sck.2");
        for elsewhere in [
            "/run/sck.2",
            "/run/systemd/ask-password/../sck",
            "/run/systemd/ask-password/a/b",
            "/run/systemd/ask-passwordsck.2",
            "/run/systemd/ask-password//",
            "",
        ] {
            assert_eq!(ask(elsewhere), Err(Problem::SocketElsewhere(elsewhere.into())), "{elsewhere}");
        }
        assert_eq!(parse("ask.1", b"[Ask]\nEcho=1\n"), Err(Problem::NoSocket));
        assert_eq!(parse("ask.1", b"Socket=/run/systemd/ask-password/sck.2\n"), Err(Problem::NoAskSection));
    }

    #[test]
    fn unescapes_as_systemd_escapes() {
        assert_eq!(unescape(r"a\nb\\c\x41\101\z\"), "a\nb\\cAA\\z\\");
        assert_eq!(unescape(r"\303\251"), "é");
        assert_eq!(unescape(r"\377"), "\u{fffd}");
    }
}
