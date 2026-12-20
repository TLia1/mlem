//! `cargo xtask record`: what systemd, the `plymouth` command and Plymouth's
//! daemon send each other during a boot of the test VM, byte for byte, kept
//! in `tests/recordings/plymouth` (docs/design/compatibility.md, "The socket").
//!
//! The VM boots with Plymouth's hook in Mlem's place, as this computer has
//! it installed, and the recorder of `tests/vm/recorder` in the middle of
//! every connection. The root's passphrase is typed into Plymouth's prompt.
//! In the real root, every option of the `plymouth` command is run once,
//! with what Mrrp does last: `deactivate`, then `quit --retain-splash`. Then
//! `plymouth-quit.service` and `plymouth-quit-wait.service` are let go, and
//! talk to nobody: the recorder answers for the daemon that has gone.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::lines::Lines;
use crate::vm::{Running, Screen, Splash, Vm};
use crate::{Gpu, root, setup, target_dir};

/// The options of docs/design/compatibility.md, "The `plymouth` command",
/// in an order that leaves Plymouth able to answer the next one. Those
/// that ask wait for xtask to type the answer.
const SCRIPT: &[&[&str]] = &[
    &[],
    &["--ping"],
    &["--has-active-vt"],
    &["--sysinit"],
    &["update", "--status=recorded"],
    &["display-message", "--text=A message from the recorder"],
    &["message", "--text=Another one"],
    &["hide-message", "--text=A message from the recorder"],
    &["pause-progress"],
    &["unpause-progress"],
    &["system-update", "--progress=42"],
    &["change-mode", "--updates"],
    &["change-mode", "--system-upgrade"],
    &["change-mode", "--shutdown"],
    &["change-mode", "--reboot"],
    &["change-mode", "--boot-up"],
    &["reload"],
    &["ask-question", "--prompt=A question from the recorder"],
    &["ask-for-password", "--prompt=A password for the recorder"],
    &["ask-for-password", "--prompt=Two tries", "--command=/usr/bin/false", "--number-of-tries=2"],
    &["frobnicate"],
    // Not those the boot sends itself: show-splash (plymouth-start.service),
    // `update-root-fs --new-root-dir=/sysroot` (plymouth-switch-root.service)
    // and `update-root-fs --read-write` (plymouth-read-write.service).
    // Plymouth 26 dumps core when they come again in the real root.
    &["hide-splash"],
    &["deactivate"],
    &["reactivate"],
    &["deactivate"],
    &["quit", "--retain-splash"],
];

/// What is typed when a prompt is up.
const ANSWER: &str = "mlem";

pub fn run() -> Result<()> {
    let dir = target_dir().join("vm/record");
    let vm = Vm {
        splash: Splash::Plymouth,
        screen: Screen::Hidden,
        terminal: false,
        catnip: true,
        gpu: Gpu::VirtioVga,
        arguments: vec!["mlem.vm.record".to_owned(), "mlem.enable=0".to_owned(), "splash".to_owned()],
        probe: true,
        snapshot: true,
        paused: false,
        vconsole: None,
        catnip_settings: String::new(),
        catnip_pictures: true,
        theme: "plain".to_owned(),
        more_disks: &[],
        tpm: false,
    };
    let mut running = vm.prepare(&dir, false)?.start()?;
    let result = record(&mut running);
    running.stop()?;
    let lines = running.probe.as_ref().map(Lines::all).unwrap_or_default();
    result.with_context(|| format!("the recorder's lines are in {}", dir.join("probe.log").display()))?;
    let text = recording(&lines)?;
    let path = root().join("tests/recordings/plymouth");
    fs::write(&path, text)?;
    eprintln!("xtask: the recording is in {}", path.display());
    Ok(())
}

fn record(running: &mut Running) -> Result<()> {
    let recorder = running.probe.clone().context("the VM has no port for the recorder")?;
    let wait = |from: usize, seconds: u64, what: &str, wanted: &dyn Fn(&str) -> bool| -> Result<usize> {
        match recorder.wait_for(from, Duration::from_secs(seconds), |line| {
            if let Some(error) = line.strip_prefix("error ") {
                return Some(Err(error.to_owned()));
            }
            wanted(line).then_some(Ok(()))
        }) {
            Some((index, _, Ok(()))) => Ok(index + 1),
            Some((_, _, Err(error))) => bail!("the recorder: {error}"),
            None => bail!("{what} did not come within {seconds} s"),
        }
    };
    // systemd's agent asks Plymouth for the root's passphrase.
    let mut read = wait(0, 90, "a password request", &|line| is_request(line, b'*'))?;
    thread::sleep(Duration::from_secs(2));
    type_text(running, &format!("{}\n", setup::PASSPHRASE))?;
    read = wait(read, 60, "the real root", &|line| line == "real-root")?;
    // Long enough for the units of the real root to have started.
    thread::sleep(Duration::from_secs(5));
    for arguments in SCRIPT {
        eprintln!("xtask: plymouth {}", arguments.join(" "));
        recorder.send(&["run"].iter().chain(arguments.iter()).copied().collect::<Vec<_>>().join("\t"))?;
        if arguments.first().is_some_and(|command| command.starts_with("ask-")) {
            let tries = if arguments.iter().any(|argument| argument.starts_with("--number-of-tries")) { 2 } else { 1 };
            for _ in 0..tries {
                read = wait(read, 10, "the question", &|line| is_request(line, b'*') || is_request(line, b'W'))?;
                thread::sleep(Duration::from_secs(1));
                type_text(running, &format!("{ANSWER}\n"))?;
            }
        }
        if arguments.is_empty() {
            // Not in the table: whatever it does, it is not waited for.
            thread::sleep(Duration::from_secs(2));
            continue;
        }
        let ended = format!(" {}", hex(arguments.join("\t").as_bytes()));
        read = wait(read, 30, "the command's end", &|line| line.starts_with("ran ") && line.ends_with(&ended))?;
    }
    recorder.send("release")?;
    read = wait(read, 10, "the release", &|line| line == "released")?;
    // plymouth-quit.service and plymouth-quit-wait.service, which nobody answers.
    thread::sleep(Duration::from_secs(5));
    // The journal, for whatever Plymouth said.
    recorder.send("journal")?;
    let end = wait(read, 20, "the journal", &|line| line == "logged")?;
    let journal: String = recorder.all()[read..end]
        .iter()
        .filter_map(|(_, line)| line.strip_prefix("log "))
        .map(|line| format!("{line}\n"))
        .collect();
    fs::write(running.dir.join("journal.log"), journal)?;
    Ok(())
}

fn type_text(running: &Running, text: &str) -> Result<()> {
    running.qmp.lock().expect("nobody panics with QMP").type_text(text)
}

/// Whether the line is a client's request of this type.
fn is_request(line: &str, kind: u8) -> bool {
    let mut words = line.split(' ');
    words.next() == Some(">") && words.nth(2).is_some_and(|hex| hex.starts_with(&format!("{kind:02x}")))
}

/// A connection, as the recorder told of it.
#[derive(Debug, Default)]
struct Connection {
    pid: String,
    uid: String,
    argv: Vec<String>,
    alone: bool,
    /// `>` or `<`, the time in ms, and the bytes.
    said: Vec<(char, String, Vec<u8>)>,
}

/// The recording's text: each connection, who made it, and what each side
/// sent, as escaped bytes.
fn recording(lines: &[(Duration, String)]) -> Result<String> {
    let mut connections: BTreeMap<u32, Connection> = BTreeMap::new();
    let mut ran = Vec::new();
    for (_, line) in lines {
        let words: Vec<&str> = line.split(' ').collect();
        match words.as_slice() {
            ["connection", n, pid, uid, argv] => {
                let argv = unhex(argv).context("a connection's command line")?;
                let argv = argv
                    .split(|byte| *byte == 0)
                    .filter(|word| !word.is_empty())
                    .map(|word| String::from_utf8_lossy(word).into_owned())
                    .collect();
                let connection =
                    Connection { pid: pid.to_string(), uid: uid.to_string(), argv, ..Connection::default() };
                connections.insert(n.parse()?, connection);
            }
            [way @ (">" | "<"), n, ms, hex] => {
                let connection = connections.get_mut(&n.parse()?).context("bytes of an unknown connection")?;
                let way = way.chars().next().unwrap_or('>');
                connection.said.push((way, ms.to_string(), unhex(hex)?));
            }
            ["alone", n, ..] => {
                if let Some(connection) = connections.get_mut(&n.parse()?) {
                    connection.alone = true;
                }
            }
            ["ran", code, output, arguments] => {
                let arguments = String::from_utf8_lossy(&unhex(arguments)?).replace('\t', " ");
                ran.push((arguments, code.to_string(), unhex(output)?));
            }
            _ => {}
        }
    }
    if connections.is_empty() {
        bail!("nobody connected to Plymouth's socket");
    }

    let mut text = String::new();
    let versions = format!("{} and {}", version("systemd"), version("plymouth"));
    let _ = writeln!(
        text,
        "# What systemd, the plymouth command and Plymouth's daemon sent each other\n\
         # during one boot of the test VM, with {versions}, made by\n\
         # `cargo xtask record` (xtask/src/record.rs). See tests/recordings/README.md.\n\
         #\n\
         # Each connection says who made it, then what each side sent, in the order\n\
         # it was sent: `>` the client, `<` Plymouth, with the time in ms since the\n\
         # recorder started, and the bytes as in Rust: \\x02, \\0, and text as it is.\n"
    );
    for (n, connection) in &connections {
        let who = match connection.argv.first() {
            Some(program) => format!("{program} {}", connection.argv[1..].join(" ")).trim_end().to_owned(),
            None => "a process that had gone".to_owned(),
        };
        let _ = writeln!(text, "connection {n} from PID {}, uid {}: {who}", connection.pid, connection.uid);
        if connection.alone {
            let _ = writeln!(text, "# plymouthd had quit: nobody answered");
        }
        for (way, ms, bytes) in &connection.said {
            let _ = writeln!(text, "{way} {ms} \"{}\"", escape(bytes));
        }
        text.push('\n');
    }
    // What the command printed, for its messages.
    let _ = writeln!(text, "# What each run of the plymouth command printed, and its exit status, in order.");
    for (arguments, code, output) in &ran {
        let _ = writeln!(text, "ran \"{arguments}\" {code} \"{}\"", escape(output));
    }
    Ok(text)
}

fn version(package: &str) -> String {
    let out = std::process::Command::new("pacman").args(["-Q", package]).output();
    match out {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).trim().to_owned(),
        _ => package.to_owned(),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(hex: &str) -> Result<Vec<u8>> {
    (0..hex.len())
        .step_by(2)
        .map(|i| hex.get(i..i + 2).and_then(|pair| u8::from_str_radix(pair, 16).ok()).context("not hex"))
        .collect()
}

/// Bytes as a Rust string has them: printable ASCII as it is, `\0`, `\n`,
/// `\\`, `\"`, and `\xNN` for the rest.
pub fn escape(bytes: &[u8]) -> String {
    let mut out = String::new();
    for &byte in bytes {
        match byte {
            0 => out.push_str("\\0"),
            b'\n' => out.push_str("\\n"),
            b'\\' => out.push_str("\\\\"),
            b'"' => out.push_str("\\\""),
            0x20..=0x7e => out.push(char::from(byte)),
            _ => {
                let _ = write!(out, "\\x{byte:02x}");
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_as_rust_does() {
        assert_eq!(escape(b"U\x02\x05abc\0"), "U\\x02\\x05abc\\0");
        assert_eq!(escape(b"\"\\\n\xff"), "\\\"\\\\\\n\\xff");
    }

    #[test]
    fn finds_requests() {
        assert!(is_request("> 3 1203 2a02", b'*'));
        assert!(!is_request("< 3 1203 2a02", b'*'));
        assert!(!is_request("> 3 1203 5502", b'*'));
    }
}
