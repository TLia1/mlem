//! `mlem log`: one boot of Mlem, put together from the journal
//! (docs/design/robustness.md, "Logging"). The journal has all of it, but
//! among PID 1's announcements and the debug lines: this keeps the moments
//! that matter, in order, with when each came. The bridge frame, the cards
//! and when each arrived, the prompts and how long each took to answer,
//! the handoff and who called it, and every warning and error.
//!
//! What was typed is not in the journal, so it cannot be here either.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

use serde_json::Value;

/// The units whose lines are Mlem's: the daemon, and the splash on the way
/// down. systemd's own lines about them come with them.
const UNITS: [&str; 2] = ["mlem.service", "mlem-shutdown@*.service"];

/// One line of the journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Since the machine started.
    pub at: Duration,
    /// Since 1970, for the boot's date.
    pub real: Duration,
    /// syslog's: 3 is an error, 4 a warning, 7 a debug line.
    pub priority: u8,
    pub unit: String,
    pub text: String,
}

pub fn run(boot: &str, file: Option<&Path>) -> ExitCode {
    let entries = match file {
        Some(file) => std::fs::File::open(file).map(|file| read(BufReader::new(file))),
        None => journal(boot),
    };
    let entries = match entries {
        Ok(entries) => entries,
        Err(e) => {
            eprintln!("mlem log: {e}");
            return ExitCode::FAILURE;
        }
    };
    if entries.is_empty() {
        eprintln!(
            "mlem log: the journal has nothing of Mlem's in this boot. Either Mlem did not start (`mlem doctor` \
             says why it might not), or this user may not read the system's journal: try `sudo mlem log`."
        );
        return ExitCode::FAILURE;
    }
    print!("{}", describe(&entries, if boot == "0" { "this boot" } else { "that boot" }));
    ExitCode::SUCCESS
}

/// `journalctl --output=json` for Mlem's units in that boot.
pub fn journal(boot: &str) -> io::Result<Vec<Entry>> {
    let mut command = Command::new("journalctl");
    command.args(["--quiet", "--no-pager", "--output=json", "--output-fields=MESSAGE,PRIORITY,_SYSTEMD_UNIT,UNIT"]);
    command.arg(format!("--boot={boot}"));
    command.args(UNITS.iter().map(|unit| format!("--unit={unit}")));
    let mut child = command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let entries = read(BufReader::new(child.stdout.take().expect("piped")));
    let out = child.wait_with_output()?;
    if !out.status.success() && entries.is_empty() {
        let said = String::from_utf8_lossy(&out.stderr);
        return Err(io::Error::other(format!("journalctl: {}", said.trim())));
    }
    Ok(entries)
}

/// The lines of `journalctl --output=json`; those that are not are skipped.
pub fn read(input: impl BufRead) -> Vec<Entry> {
    input.lines().map_while(Result::ok).filter_map(|line| parse(&line)).collect()
}

fn parse(json: &str) -> Option<Entry> {
    let value: Value = serde_json::from_str(json).ok()?;
    let get = |name: &str| value.get(name).and_then(Value::as_str);
    let time = |name: &str| Some(Duration::from_micros(get(name)?.parse().ok()?));
    let text = match value.get("MESSAGE")? {
        Value::String(text) => text.clone(),
        // What is not UTF-8, or has control characters in it.
        Value::Array(bytes) => {
            let bytes: Vec<u8> = bytes.iter().filter_map(|byte| byte.as_u64()?.try_into().ok()).collect();
            String::from_utf8_lossy(&bytes).into_owned()
        }
        _ => return None,
    };
    Some(Entry {
        at: time("__MONOTONIC_TIMESTAMP")?,
        real: time("__REALTIME_TIMESTAMP").unwrap_or_default(),
        priority: get("PRIORITY").and_then(|priority| priority.parse().ok()).unwrap_or(6),
        unit: get("_SYSTEMD_UNIT").or_else(|| get("UNIT")).unwrap_or_default().to_owned(),
        text: text.chars().filter(|c| !c.is_control()).collect(),
    })
}

/// A request for a passphrase, while it is open.
#[derive(Debug)]
struct Asked {
    at: Duration,
    answered: bool,
}

/// The boot as a timeline, then what it adds up to.
pub fn describe(entries: &[Entry], which: &str) -> String {
    let mut out = String::new();
    if let Some(first) = entries.first() {
        let started = first.real.saturating_sub(first.at);
        let _ = writeln!(out, "Mlem in {which}, which began {}\n", utc(started));
    }
    let mut open: BTreeMap<String, Asked> = BTreeMap::new();
    let (mut asked, mut answered, mut typing) = (0, 0, Duration::ZERO);
    let (mut warnings, mut errors) = (0, 0);
    let mut unit = "";
    for entry in entries {
        let Some(what) = moment(entry, &mut open, &mut asked, &mut answered, &mut typing) else { continue };
        if entry.unit != unit && !entry.unit.is_empty() {
            if !unit.is_empty() {
                let _ = writeln!(out, "\n{}", entry.unit);
            }
            unit = &entry.unit;
        }
        let mark = match entry.priority {
            0..=3 => {
                errors += 1;
                "error: "
            }
            4 => {
                warnings += 1;
                "warning: "
            }
            _ => "",
        };
        let _ = writeln!(out, "{:>8.3} s  {mark}{what}", entry.at.as_secs_f64());
    }
    out.push('\n');
    let plural = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    match asked {
        0 => out.push_str("Nothing was asked for.\n"),
        _ => {
            let _ = writeln!(
                out,
                "{}, {} answered here, after {:.1} s of waiting in all.",
                plural(asked, "request"),
                answered,
                typing.as_secs_f64()
            );
        }
    }
    match (warnings, errors) {
        (0, 0) => out.push_str("No warnings and no errors.\n"),
        _ => {
            let _ = writeln!(out, "{} and {}, marked above.", plural(warnings, "warning"), plural(errors, "error"));
        }
    }
    out.push_str("Lines that journald read at once have the same time: the first ones, before it has started.\n");
    out
}

/// What a line says, if it is one of the moments that matter.
fn moment(
    entry: &Entry,
    open: &mut BTreeMap<String, Asked>,
    asked: &mut usize,
    answered: &mut usize,
    typing: &mut Duration,
) -> Option<String> {
    let text = entry.text.as_str();
    if entry.priority >= 7 {
        return None;
    }
    // A request: asked, answered by Mlem, or gone.
    if let Some(rest) = text.strip_prefix("request ") {
        let (file, rest) = rest.split_once(' ')?;
        if let Some(rest) = rest.strip_prefix("from PID ") {
            let (pid, question) = rest.split_once(": ")?;
            open.insert(file.to_owned(), Asked { at: entry.at, answered: false });
            *asked += 1;
            return Some(format!("asked for by PID {pid}: {question}"));
        }
        if rest.starts_with("answered") {
            let after = open.get_mut(file).map(|request| {
                request.answered = true;
                entry.at.saturating_sub(request.at)
            });
            *answered += 1;
            *typing += after.unwrap_or_default();
            return Some(match after {
                Some(after) => format!("answered, {:.2} s after it was asked", after.as_secs_f64()),
                None => "a request answered".to_owned(),
            });
        }
        if rest == "has gone" {
            let request = open.remove(file)?;
            if request.answered {
                return None;
            }
            let after = entry.at.saturating_sub(request.at);
            return Some(format!(
                "a request went, {:.2} s after it was asked, without an answer from Mlem: answered elsewhere, or expired",
                after.as_secs_f64()
            ));
        }
        return (entry.priority <= 4).then(|| text.to_owned());
    }
    if entry.priority <= 4 {
        return Some(text.to_owned());
    }
    // The theme, the bridge frame, the cards, the outputs, the keyboards,
    // the renderer, the handoff, the end.
    const SHOWN: [&str; 22] = [
        "started on tty",
        "ready, ",
        "bridge frame: ",
        "the firmware's logo: ",
        "theme ",
        "the plain look",
        "progress ",
        "card ",
        "output ",
        "keyboard ",
        "grabbed ",
        "renderer ",
        "plymouth: ",
        "PID 1 is in the real root",
        "switched away from tty",
        "back on tty",
        "SysRq ",
        "Ctrl+Alt+Delete",
        "the boot took ",
        "another mlemd shows the splash",
        "mlemd ended with ",
        "done",
    ];
    // systemd's own lines about the unit ("Started", "Deactivated
    // successfully") are left out, but for its warnings and errors.
    if !SHOWN.iter().any(|start| text.starts_with(start)) {
        return None;
    }
    if text == "done" {
        return Some("done: Mlem has left".to_owned());
    }
    Some(text.to_owned())
}

/// `2026-12-21 08:12 UTC`.
fn utc(since_1970: Duration) -> String {
    let seconds = since_1970.as_secs();
    let days = (seconds / 86_400) as i64;
    let (hour, minute) = ((seconds % 86_400) / 3600, (seconds % 3600) / 60);
    // From days since 1970 to a date, as in Howard Hinnant's `civil_from_days`.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 { month_index + 3 } else { month_index - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(at_ms: u64, priority: u8, text: &str) -> Entry {
        Entry {
            at: Duration::from_millis(at_ms),
            real: Duration::from_secs(1_797_816_549) + Duration::from_millis(at_ms),
            priority,
            unit: "mlem.service".to_owned(),
            text: text.to_owned(),
        }
    }

    /// Lines of the VM's `unlock` and `to-mrrp`, as mlemd writes them.
    fn boot() -> Vec<Entry> {
        vec![
            entry(683, 6, "bundle: 5 entries, from /usr/lib/mlem/bundle"),
            entry(683, 6, "theme default"),
            entry(683, 6, "started on tty1"),
            entry(683, 6, "card dri/card0: simpledrm"),
            entry(683, 6, "output 0: Unknown-1 1280x800@60, lit, simpledrm on dri/card0"),
            entry(683, 6, "bridge frame: Catnip's: #000000, with the firmware's logo, 193x58 at 543,371, in 1280x800"),
            entry(683, 7, "event OutputAdded(OutputId(0))"),
            entry(684, 6, "ready, 38 ms after the start"),
            entry(684, 7, "plymouth 1: PID 1"),
            entry(726, 6, "card dri/card0 has gone"),
            entry(730, 6, "card dri/card1: virtio_gpu"),
            entry(776, 6, "output 1: first frame, framebuffer 45, with a mode-set"),
            entry(
                785,
                6,
                "request ask.3605 from PID 134: \"Please enter passphrase for disk root:\", Passphrase, id cryptsetup:/dev/vda2",
            ),
            entry(1369, 6, "request ask.3605 answered through sck.537d"),
            entry(1369, 6, "request ask.3605 has gone"),
            entry(1400, 6, "request ask.9 from PID 140: \"Please enter passphrase for disk home:\", Passphrase"),
            entry(4400, 6, "request ask.9 has gone"),
            entry(2449, 6, "PID 1 is in the real root"),
            entry(3000, 4, "card dri/card1: Permission denied"),
            entry(5081, 6, "plymouth: deactivate from PID 359 (mrrpd)"),
            entry(5300, 6, "plymouth: quit --retain-splash from PID 360 (mrrp-greeter)"),
            entry(5310, 6, "done"),
        ]
    }

    #[test]
    fn a_boot() {
        let text = describe(&boot(), "this boot");
        assert!(text.starts_with("Mlem in this boot, which began 2026-12-21 01:29 UTC\n"), "{text}");
        assert!(text.contains("   0.683 s  bridge frame: Catnip's: #000000"), "{text}");
        assert!(text.contains("   0.730 s  card dri/card1: virtio_gpu"), "{text}");
        assert!(text.contains("   1.369 s  answered, 0.58 s after it was asked"), "{text}");
        assert!(text.contains("   4.400 s  a request went, 3.00 s after it was asked, without an answer"), "{text}");
        assert!(text.contains("   3.000 s  warning: card dri/card1: Permission denied"), "{text}");
        assert!(text.contains("   5.081 s  plymouth: deactivate from PID 359 (mrrpd)"), "{text}");
        assert!(text.contains("   5.310 s  done: Mlem has left"), "{text}");
        assert!(text.contains("2 requests, 1 answered here, after 0.6 s of waiting in all."), "{text}");
        assert!(text.contains("1 warning and 0 errors, marked above."), "{text}");
        // Neither the debug lines nor what says nothing about the boot.
        assert!(!text.contains("event ") && !text.contains("plymouth 1") && !text.contains("bundle:"), "{text}");
        // Once: the answer says it.
        assert_eq!(text.matches("ask.3605").count(), 0, "{text}");
    }

    #[test]
    fn the_way_down_has_a_heading() {
        let mut entries = boot();
        let mut down = entry(90_000, 6, "another mlemd shows the splash: it is told reboot");
        down.unit = "mlem-shutdown@reboot.service".to_owned();
        entries.push(down);
        let text = describe(&entries, "that boot");
        assert!(text.contains("\nmlem-shutdown@reboot.service\n  90.000 s  another mlemd"), "{text}");
    }

    #[test]
    fn lines_of_journalctl() {
        let json = concat!(
            r#"{"__REALTIME_TIMESTAMP":"1797816549683409","__MONOTONIC_TIMESTAMP":"683409","PRIORITY":"6","#,
            r#""_SYSTEMD_UNIT":"mlem.service","MESSAGE":"started on tty1"}"#,
            "\nnot json\n",
            r#"{"__MONOTONIC_TIMESTAMP":"3000000","PRIORITY":"4","UNIT":"mlem.service","#,
            r#""MESSAGE":[99,97,114,100,10,255]}"#,
            "\n"
        );
        let entries = read(json.as_bytes());
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].at, Duration::from_micros(683_409));
        assert_eq!(entries[0].unit, "mlem.service");
        assert_eq!(entries[1].priority, 4);
        assert_eq!(entries[1].text, "card\u{fffd}");
    }

    #[test]
    fn dates() {
        assert_eq!(utc(Duration::ZERO), "1970-01-01 00:00 UTC");
        assert_eq!(utc(Duration::from_secs(951_782_400)), "2000-02-29 00:00 UTC");
        assert_eq!(utc(Duration::from_secs(1_797_816_549)), "2026-12-21 01:29 UTC");
    }
}
