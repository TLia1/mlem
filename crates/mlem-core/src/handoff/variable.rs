//! `CatnipHandoff`, the variable Catnip writes just before it starts the
//! kernel (docs/design/handoff.md, "What Catnip hands over"). Little-endian,
//! 72 bytes:
//!
//! ```text
//!  0  4  version, 1
//!  4  4  flags: bit 0, Catnip drew this frame; bit 1, there is a picture
//!  8  8  width and height of the mode Catnip left
//! 16  4  the colour, 0x00RRGGBB
//! 20  4  where the picture came from: 0 none, 1 the firmware's logo, 2 Catnip's theme
//! 24 16  the picture's rectangle: x, y, width, height, in pixels of that mode
//! 40 32  SHA-256 of the picture's file, or of the BGRT's image
//! ```
//!
//! A wrong variable costs the bridge frame, never more: anything that is
//! not exactly this is refused, and Mlem looks for the next source.

use crate::plain::Rgb;

/// Its name and Catnip's vendor GUID, as `efivarfs` joins them.
pub const NAME: &str = "CatnipHandoff";
pub const GUID: &str = "fc5bb4a2-d358-4229-b701-c4f8d1c51ee2";
pub const SIZE: usize = 72;
pub const VERSION: u32 = 1;

const DREW: u32 = 1 << 0;
const PICTURE: u32 = 1 << 1;

/// `EFI_VARIABLE_NON_VOLATILE`: Catnip's is volatile, and lives until the
/// next reset. One that would outlive it is not from this boot.
pub const NON_VOLATILE: u32 = 1;

/// A rectangle in pixels of a mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    /// Whether it lies inside a screen of `size`, and is not empty.
    pub fn inside(&self, size: (u32, u32)) -> bool {
        self.width > 0
            && self.height > 0
            && self.x.checked_add(self.width).is_some_and(|right| right <= size.0)
            && self.y.checked_add(self.height).is_some_and(|bottom| bottom <= size.1)
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// A rectangle of `size` in the middle of a screen, if it fits there.
    pub fn centred(size: (u32, u32), screen: (u32, u32)) -> Option<Self> {
        let rect = Self {
            x: screen.0.checked_sub(size.0)? / 2,
            y: screen.1.checked_sub(size.1)? / 2,
            width: size.0,
            height: size.1,
        };
        rect.inside(screen).then_some(rect)
    }
}

impl std::fmt::Display for Rect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}x{} at {},{}", self.width, self.height, self.x, self.y)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PictureSource {
    /// The firmware's logo, as the BGRT has it.
    FirmwareLogo,
    /// A picture of Catnip's theme, which `mlem bundle` put in the bundle.
    Theme,
}

/// The picture Catnip drew, and where.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placed {
    pub source: PictureSource,
    pub rect: Rect,
    pub sha256: [u8; 32],
}

/// What Catnip left on the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Variable {
    /// Catnip drew this frame; otherwise it left the firmware's picture alone.
    pub drew: bool,
    pub mode: (u32, u32),
    pub colour: Rgb,
    pub picture: Option<Placed>,
}

/// Why a variable is not believed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    Size(usize),
    Version(u32),
    /// It would outlive the boot: not Catnip's.
    NonVolatile,
    NoMode,
    /// The picture comes from nowhere Mlem knows.
    Source(u32),
    /// The picture's rectangle is not inside the mode.
    Outside(Rect),
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Size(size) => write!(f, "it has {size} bytes, not {SIZE}"),
            Self::Version(version) => write!(f, "it is of version {version}, not {VERSION}"),
            Self::NonVolatile => write!(f, "it is non-volatile, so not from this boot's Catnip"),
            Self::NoMode => write!(f, "its mode is empty"),
            Self::Source(source) => write!(f, "its picture comes from source {source}, which Mlem does not know"),
            Self::Outside(rect) => write!(f, "its picture, {rect}, is not inside its mode"),
        }
    }
}

impl Variable {
    /// Reads the variable's contents, with its attributes as `efivarfs`
    /// gives them.
    pub fn parse(attributes: u32, data: &[u8]) -> Result<Self, Problem> {
        let data: &[u8; SIZE] = data.try_into().map_err(|_| Problem::Size(data.len()))?;
        let word = |at: usize| u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
        let version = word(0);
        if version != VERSION {
            return Err(Problem::Version(version));
        }
        if attributes & NON_VOLATILE != 0 {
            return Err(Problem::NonVolatile);
        }
        let flags = word(4);
        let mode = (word(8), word(12));
        if mode.0 == 0 || mode.1 == 0 {
            return Err(Problem::NoMode);
        }
        let colour = word(16);
        let colour = Rgb((colour >> 16) as u8, (colour >> 8) as u8, colour as u8);
        let picture = if flags & PICTURE == 0 {
            None
        } else {
            let source = match word(20) {
                1 => PictureSource::FirmwareLogo,
                2 => PictureSource::Theme,
                other => return Err(Problem::Source(other)),
            };
            let rect = Rect { x: word(24), y: word(28), width: word(32), height: word(36) };
            if !rect.inside(mode) {
                return Err(Problem::Outside(rect));
            }
            let mut sha256 = [0; 32];
            sha256.copy_from_slice(&data[40..72]);
            Some(Placed { source, rect, sha256 })
        };
        Ok(Self { drew: flags & DREW != 0, mode, colour, picture })
    }

    /// The bytes Catnip writes for it: for tests, and the fuzzer's seeds.
    pub fn to_bytes(&self) -> [u8; SIZE] {
        let mut out = [0; SIZE];
        let mut put = |at: usize, value: u32| out[at..at + 4].copy_from_slice(&value.to_le_bytes());
        put(0, VERSION);
        put(4, (u32::from(self.drew) * DREW) | (u32::from(self.picture.is_some()) * PICTURE));
        put(8, self.mode.0);
        put(12, self.mode.1);
        put(16, (u32::from(self.colour.0) << 16) | (u32::from(self.colour.1) << 8) | u32::from(self.colour.2));
        if let Some(picture) = &self.picture {
            put(20, if picture.source == PictureSource::FirmwareLogo { 1 } else { 2 });
            put(24, picture.rect.x);
            put(28, picture.rect.y);
            put(32, picture.rect.width);
            put(36, picture.rect.height);
            out[40..].copy_from_slice(&picture.sha256);
        }
        out
    }
}
