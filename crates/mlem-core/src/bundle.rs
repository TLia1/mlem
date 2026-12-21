//! The bundle: the one file in the initramfs with Mlem's settings, theme and
//! keymap, made by `mlem bundle` when the initramfs is built
//! (docs/design/configuration.md, "The bundle").
//!
//! An uncompressed archive with an index, read through one open descriptor.
//! All numbers are little-endian:
//!
//! ```text
//! "MLEMBNDL"   8 bytes
//! version      u32
//! entries      u32
//! each entry:  name length u16, name (UTF-8), offset u64, length u64
//! the entries' contents, at their offsets
//! ```
//!
//! It is made by root inside a signed initramfs, and still checked: the
//! version, and that every entry lies inside the file.

/// The first bytes of every bundle.
pub const MAGIC: [u8; 8] = *b"MLEMBNDL";

/// A bundle of another version is refused: `mlem bundle` and `mlemd` come
/// from the same package.
pub const VERSION: u32 = 1;

/// No index is larger: a few dozen entries.
pub const INDEX_LIMIT: usize = 64 * 1024;

/// Names of the entries `mlem bundle` writes and `mlemd` reads.
pub mod names {
    /// The settings, checked, as `Config::to_toml` writes them.
    pub const SETTINGS: &str = "settings.toml";
    /// The keymap, compiled by xkbcommon, as text.
    pub const KEYMAP: &str = "keymap";
    /// The short names of its layouts, as `XKBLAYOUT` has them: `fr,us`.
    pub const LAYOUTS: &str = "layouts";
    /// The locale's Compose table, with its includes put in.
    pub const COMPOSE: &str = "compose";
    /// The locale it is for, such as `fr_FR.UTF-8`.
    pub const COMPOSE_LOCALE: &str = "compose-locale";
    /// The language of the theme's texts, as `/etc/locale.conf` names it
    /// for messages: `fr_FR.UTF-8`. Without it, English (M6).
    pub const LANGUAGE: &str = "language";
    /// Catnip's handoff pictures, decoded (`Picture::to_bundle`), each
    /// named by the SHA-256 of its file in hex after this.
    pub const HANDOFF: &str = "handoff/";
    /// A theme's files, by their paths in its folder after `themes/NAME/`:
    /// those that `theme.toml` names, and the `.slint` files (M4); those of
    /// the themes it extends, and the translations for [`LANGUAGE`] (M6).
    /// The default theme is in the renderer, and has none.
    pub const THEMES: &str = "themes/";
    /// `/var/lib/mlem/state.toml` as `mlem save` left it: the earlier boots
    /// that progress is measured against (M5).
    pub const STATE: &str = "state.toml";
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub offset: u64,
    pub length: u64,
}

/// The index of a bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Index {
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    NotABundle,
    Version(u32),
    /// The index ends before it says it does.
    Truncated,
    /// An entry lies outside the file.
    OutOfBounds(String),
    BadName,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotABundle => write!(f, "it is not a bundle"),
            Self::Version(version) => write!(f, "it is a bundle of version {version}, and this is version {VERSION}"),
            Self::Truncated => write!(f, "its index is cut short"),
            Self::OutOfBounds(name) => write!(f, "its entry {name:?} lies outside the file"),
            Self::BadName => write!(f, "an entry's name is not UTF-8"),
        }
    }
}

impl Index {
    /// Reads the index from the first bytes of a bundle of `size` bytes.
    pub fn parse(head: &[u8], size: u64) -> Result<Self, Problem> {
        let mut reader = Reader(head);
        if reader.take(8).ok_or(Problem::NotABundle)? != MAGIC {
            return Err(Problem::NotABundle);
        }
        let version = reader.u32().ok_or(Problem::Truncated)?;
        if version != VERSION {
            return Err(Problem::Version(version));
        }
        let count = reader.u32().ok_or(Problem::Truncated)?;
        let mut entries = Vec::new();
        for _ in 0..count {
            let length = reader.u16().ok_or(Problem::Truncated)?;
            let name = reader.take(usize::from(length)).ok_or(Problem::Truncated)?;
            let name = std::str::from_utf8(name).map_err(|_| Problem::BadName)?.to_owned();
            let offset = reader.u64().ok_or(Problem::Truncated)?;
            let length = reader.u64().ok_or(Problem::Truncated)?;
            if offset.checked_add(length).is_none_or(|end| end > size) {
                return Err(Problem::OutOfBounds(name));
            }
            entries.push(Entry { name, offset, length });
        }
        Ok(Self { entries })
    }

    pub fn get(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.name == name)
    }
}

/// Writes a bundle of these entries.
pub fn write(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let index: usize = 16 + entries.iter().map(|(name, _)| 2 + name.len() + 16).sum::<usize>();
    let mut out = Vec::with_capacity(index + entries.iter().map(|(_, data)| data.len()).sum::<usize>());
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&u32::try_from(entries.len()).expect("a few entries").to_le_bytes());
    let mut offset = index as u64;
    for (name, data) in entries {
        out.extend_from_slice(&u16::try_from(name.len()).expect("a short name").to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&(data.len() as u64).to_le_bytes());
        offset += data.len() as u64;
    }
    for (_, data) in entries {
        out.extend_from_slice(data);
    }
    out
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(taken)
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contents<'a>(bundle: &'a [u8], index: &Index, name: &str) -> &'a [u8] {
        let entry = index.get(name).unwrap();
        &bundle[entry.offset as usize..(entry.offset + entry.length) as usize]
    }

    #[test]
    fn reads_what_it_writes() {
        let bundle = write(&[("keymap", b"xkb_keymap {}"), ("layouts", b"fr,us"), ("empty", b"")]);
        let index = Index::parse(&bundle, bundle.len() as u64).unwrap();
        assert_eq!(index.entries.len(), 3);
        assert_eq!(contents(&bundle, &index, "keymap"), b"xkb_keymap {}");
        assert_eq!(contents(&bundle, &index, "layouts"), b"fr,us");
        assert_eq!(contents(&bundle, &index, "empty"), b"");
        assert!(index.get("theme").is_none());
    }

    #[test]
    fn refuses_what_does_not_fit() {
        let bundle = write(&[("keymap", b"xkb_keymap {}")]);
        assert_eq!(Index::parse(b"MLEMBNDX", 8), Err(Problem::NotABundle));
        let mut other = bundle.clone();
        other[8] = 2;
        assert_eq!(Index::parse(&other, other.len() as u64), Err(Problem::Version(2)));
        assert_eq!(Index::parse(&bundle[..20], bundle.len() as u64), Err(Problem::Truncated));
        assert_eq!(Index::parse(&bundle, bundle.len() as u64 - 1), Err(Problem::OutOfBounds("keymap".into())));
        let mut huge = bundle.clone();
        // The entry's offset, made to overflow when its length is added.
        let at = 16 + 2 + "keymap".len();
        huge[at..at + 8].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(Index::parse(&huge, u64::MAX), Err(Problem::OutOfBounds("keymap".into())));
    }
}
