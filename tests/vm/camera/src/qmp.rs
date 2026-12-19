//! QEMU's machine protocol: one JSON object a line, each command answered
//! with `return` or `error`, and events in between.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

#[derive(Debug)]
pub struct Qmp {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl Qmp {
    /// Takes QEMU's greeting and leaves the negotiation mode.
    pub fn new(stream: UnixStream) -> Result<Self> {
        let mut qmp = Self { reader: BufReader::new(stream.try_clone()?), writer: stream };
        let greeting = qmp.read()?;
        if greeting.get("QMP").is_none() {
            bail!("QEMU did not greet as QMP does: {greeting}");
        }
        qmp.execute("qmp_capabilities", None)?;
        Ok(qmp)
    }

    /// Runs a command and returns what it returned.
    pub fn execute(&mut self, command: &str, arguments: Option<Value>) -> Result<Value> {
        let mut request = json!({ "execute": command });
        if let Some(arguments) = arguments {
            request["arguments"] = arguments;
        }
        let mut line = request.to_string();
        line.push('\n');
        self.writer.write_all(line.as_bytes()).with_context(|| format!("sending {command} to QEMU"))?;
        loop {
            let answer = self.read()?;
            if let Some(value) = answer.get("return") {
                return Ok(value.clone());
            }
            if let Some(error) = answer.get("error") {
                let text = error.get("desc").and_then(Value::as_str).unwrap_or("no reason given");
                bail!("QEMU refused {command}: {text}");
            }
            // An event, which nobody here waits for.
        }
    }

    /// Writes what the screen shows now to `path`, as a PPM picture.
    pub fn screendump(&mut self, path: &Path) -> Result<()> {
        let filename = path.to_str().context("the picture's path is not UTF-8")?;
        self.execute("screendump", Some(json!({ "filename": filename }))).map(drop)
    }

    /// Presses these keys together, in this order, and lets them go:
    /// QEMU's names, such as `alt`, `sysrq`, `h` or `ret`.
    pub fn send_keys(&mut self, keys: &[&str]) -> Result<()> {
        let keys: Vec<Value> = keys.iter().map(|key| json!({ "type": "qcode", "data": key })).collect();
        self.execute("send-key", Some(json!({ "keys": keys }))).map(drop)
    }

    /// Types text that has a key of its own on a US keyboard for each
    /// character: letters, digits and a few signs.
    pub fn type_text(&mut self, text: &str) -> Result<()> {
        for c in text.chars() {
            let (key, shift) = qcode(c).with_context(|| format!("no key for {c:?}"))?;
            if shift { self.send_keys(&["shift", &key])? } else { self.send_keys(&[&key])? }
        }
        Ok(())
    }

    fn read(&mut self) -> Result<Value> {
        let mut line = String::new();
        if self.reader.read_line(&mut line).context("reading from QEMU")? == 0 {
            bail!("QEMU has gone");
        }
        serde_json::from_str(&line).with_context(|| format!("QEMU said something that is not JSON: {line:?}"))
    }
}

/// The key for a character on a US keyboard, and whether it needs Shift.
fn qcode(c: char) -> Option<(String, bool)> {
    Some(match c {
        'a'..='z' | '0'..='9' => (c.to_string(), false),
        'A'..='Z' => (c.to_ascii_lowercase().to_string(), true),
        ' ' => ("spc".into(), false),
        '\n' => ("ret".into(), false),
        '-' => ("minus".into(), false),
        '.' => ("dot".into(), false),
        '/' => ("slash".into(), false),
        '=' => ("equal".into(), false),
        ',' => ("comma".into(), false),
        ';' => ("semicolon".into(), false),
        '\'' => ("apostrophe".into(), false),
        '[' => ("bracket_left".into(), false),
        ']' => ("bracket_right".into(), false),
        '\\' => ("backslash".into(), false),
        '!' => ("1".into(), true),
        '@' => ("2".into(), true),
        '#' => ("3".into(), true),
        '$' => ("4".into(), true),
        '%' => ("5".into(), true),
        '&' => ("7".into(), true),
        '*' => ("8".into(), true),
        '(' => ("9".into(), true),
        ')' => ("0".into(), true),
        '_' => ("minus".into(), true),
        '+' => ("equal".into(), true),
        ':' => ("semicolon".into(), true),
        '"' => ("apostrophe".into(), true),
        '<' => ("comma".into(), true),
        '>' => ("dot".into(), true),
        '?' => ("slash".into(), true),
        '|' => ("backslash".into(), true),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters_are_keys() {
        assert_eq!(qcode('m'), Some(("m".into(), false)));
        assert_eq!(qcode('M'), Some(("m".into(), true)));
        assert_eq!(qcode('\n'), Some(("ret".into(), false)));
        assert_eq!(qcode('>'), Some(("dot".into(), true)));
        assert_eq!(qcode('é'), None);
    }
}
