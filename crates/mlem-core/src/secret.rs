//! What is typed into a prompt (docs/design/unlocking.md, "The secret"):
//! one buffer of a fixed size, wiped after use and when dropped, that
//! `mlemd` locks into memory.
//!
//! The answer to systemd is `+` and the passphrase, in one datagram. The
//! buffer keeps the `+` in front, so that the answer is sent from here
//! without a copy that would have to be wiped too.

use zeroize::Zeroize;

/// Room for the passphrase: 1 KiB.
pub const CAPACITY: usize = 1024;

/// The most characters a prompt takes. Each is at most 4 bytes of UTF-8,
/// so they always fit. cryptsetup takes no more than 512 from a prompt.
pub const MAX_CHARS: u32 = 256;

/// A passphrase being typed. It lives on the heap, in one place for its
/// whole life: moving it would leave a copy behind.
pub struct Passphrase {
    /// `+`, then the passphrase.
    bytes: [u8; 1 + CAPACITY],
    len: usize,
    chars: u32,
}

impl Passphrase {
    pub fn new() -> Box<Self> {
        let mut passphrase = Box::new(Self { bytes: [0; 1 + CAPACITY], len: 0, chars: 0 });
        passphrase.bytes[0] = b'+';
        passphrase
    }

    /// Adds a character. Returns false if it does not fit.
    pub fn push(&mut self, c: char) -> bool {
        let width = c.len_utf8();
        if self.chars >= MAX_CHARS || self.len + width > CAPACITY {
            return false;
        }
        c.encode_utf8(&mut self.bytes[1 + self.len..1 + self.len + width]);
        self.len += width;
        self.chars += 1;
        true
    }

    /// Removes the last character. Returns false if there was none.
    pub fn pop(&mut self) -> bool {
        let Some(last) = self.as_str().chars().next_back() else { return false };
        let width = last.len_utf8();
        self.bytes[1 + self.len - width..1 + self.len].zeroize();
        self.len -= width;
        self.chars -= 1;
        true
    }

    /// Removes every character, and leaves nothing of them in memory.
    pub fn wipe(&mut self) {
        self.bytes[1..].zeroize();
        self.len = 0;
        self.chars = 0;
    }

    /// How many characters: what the prompt shows as dots.
    pub fn chars(&self) -> u32 {
        self.chars
    }

    /// What was typed, for a question whose answer may be shown (`Echo`).
    pub fn as_str(&self) -> &str {
        // Only whole characters are ever written.
        std::str::from_utf8(&self.bytes[1..1 + self.len]).unwrap_or_default()
    }

    /// `+` and the passphrase: the answer, as systemd wants it.
    pub fn answer(&self) -> &[u8] {
        &self.bytes[..1 + self.len]
    }

    /// The memory to lock.
    pub fn memory(&mut self) -> &mut [u8] {
        &mut self.bytes
    }
}

impl Drop for Passphrase {
    fn drop(&mut self) {
        self.bytes.zeroize();
    }
}

/// Never what was typed, nor how much.
impl std::fmt::Debug for Passphrase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Passphrase(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_whole_characters() {
        let mut passphrase = Passphrase::new();
        assert_eq!(passphrase.answer(), b"+");
        for c in "pêche".chars() {
            assert!(passphrase.push(c));
        }
        assert_eq!((passphrase.as_str(), passphrase.chars()), ("pêche", 5));
        assert_eq!(passphrase.answer(), "+pêche".as_bytes());
        assert!(passphrase.pop() && passphrase.pop() && passphrase.pop());
        assert_eq!((passphrase.as_str(), passphrase.chars()), ("pê", 2));
        assert!(passphrase.pop());
        assert_eq!(passphrase.as_str(), "p");
        passphrase.wipe();
        assert!(!passphrase.pop());
        assert_eq!(passphrase.answer(), b"+");
        assert!(passphrase.bytes[1..].iter().all(|&b| b == 0), "nothing is left");
        assert_eq!(format!("{passphrase:?}"), "Passphrase(..)");
    }

    #[test]
    fn stops_when_full() {
        let mut passphrase = Passphrase::new();
        for _ in 0..MAX_CHARS {
            assert!(passphrase.push('😺'));
        }
        assert!(!passphrase.push('a'));
        assert_eq!(passphrase.answer().len(), 1 + 4 * MAX_CHARS as usize);
    }
}
