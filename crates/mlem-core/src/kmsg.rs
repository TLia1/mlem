//! The kernel's log, as `/dev/kmsg` gives it, for the details view
//! (docs/design/themes.md, "The details view"). Each read is one record:
//!
//! ```text
//! 6,339,5140900,-;NET: Registered PF_INET6 protocol family
//!  SUBSYSTEM=net
//! ```
//!
//! Priority and facility, sequence number, µs since the start, flags, then
//! the text, in which the kernel writes every byte that is not printable
//! as `\xNN`. Lines that start with a space are the device's, and are left out.

/// The longest line the details view gets: a longer one is cut.
pub const MAX_LINE: usize = 240;

/// One message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// 0 (emergency) to 7 (debug).
    pub level: u8,
    /// 0 for the kernel's own; 3 for daemons, such as systemd in the initramfs.
    pub facility: u32,
    pub sequence: u64,
    /// Since the start, in µs.
    pub at: u64,
    pub text: String,
}

impl Record {
    /// What the details view shows of it: everything but debug messages.
    pub fn is_shown(&self) -> bool {
        self.level < 7
    }

    /// As `dmesg` shows it.
    pub fn line(&self) -> String {
        let mut line = format!("[{:5}.{:06}] {}", self.at / 1_000_000, self.at % 1_000_000, self.text);
        cut(&mut line, MAX_LINE);
        line
    }
}

/// A record, as one read gives it. None if it is not one.
pub fn parse(bytes: &[u8]) -> Option<Record> {
    let first = bytes.split(|byte| *byte == b'\n').next()?;
    let at = first.iter().position(|byte| *byte == b';')?;
    let (head, text) = (std::str::from_utf8(&first[..at]).ok()?, &first[at + 1..]);
    let mut fields = head.split(',');
    let priority: u32 = fields.next()?.parse().ok()?;
    let sequence = fields.next()?.parse().ok()?;
    let at = fields.next()?.parse().ok()?;
    Some(Record { level: (priority & 7) as u8, facility: priority >> 3, sequence, at, text: unescaped(text) })
}

/// `\xNN` as the byte it stands for, and the bytes as UTF-8. A line break
/// in the text ends it: the details view shows one line for each message.
fn unescaped(text: &[u8]) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        let escaped = text.get(at..at + 4).filter(|four| four.starts_with(b"\\x")).and_then(|four| {
            let hex = std::str::from_utf8(&four[2..]).ok()?;
            u8::from_str_radix(hex, 16).ok()
        });
        match escaped {
            Some(b'\n') => break,
            Some(byte) => {
                bytes.push(byte);
                at += 4;
            }
            None => {
                bytes.push(text[at]);
                at += 1;
            }
        }
    }
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    text.retain(|c| !c.is_control() || c == '\t');
    text
}

/// Cuts `text` to at most `most` bytes, at a character's boundary.
pub fn cut(text: &mut String, most: usize) {
    if text.len() > most {
        let mut end = most;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_is_read() {
        let record = parse(b"6,339,5140900,-;NET: Registered PF_INET6 protocol family\n SUBSYSTEM=net\n").unwrap();
        assert_eq!(record.level, 6);
        assert_eq!(record.facility, 0);
        assert_eq!(record.sequence, 339);
        assert_eq!(record.line(), "[    5.140900] NET: Registered PF_INET6 protocol family");
        assert!(record.is_shown());
        let systemd = parse(b"30,1200,812000,-;systemd[1]: Started Journal Service.").unwrap();
        assert_eq!((systemd.level, systemd.facility), (6, 3));
        assert!(!parse(b"7,1,2,-;debug").unwrap().is_shown());
        assert_eq!(parse(b"no record"), None);
    }

    #[test]
    fn escaped_bytes_are_unescaped() {
        let record = parse(b"4,1,2,-;caf\\xc3\\xa9 \\x1b[1mbold\\x0asecond line").unwrap();
        assert_eq!(record.text, "café [1mbold");
    }

    #[test]
    fn long_lines_are_cut_at_a_character() {
        let mut text = "é".repeat(200);
        cut(&mut text, 241);
        assert_eq!(text.len(), 240);
    }
}
