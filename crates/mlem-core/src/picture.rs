//! Pictures of the bridge frame (docs/design/handoff.md, "The bridge
//! frame"): 8-bit RGBA with straight alpha, which Catnip and Mlem draw with
//! the one formula of [`crate::handoff::blend`].
//!
//! Two kinds reach `mlemd`. The firmware's logo is a BMP, which `mlemd`
//! decodes itself with [`Picture::from_bmp`], opaque, as the firmware drew
//! it. Catnip's handoff picture comes from a theme, and `mlemd` never
//! decodes a theme's file (docs/design/security.md): `mlem bundle` decodes
//! it and puts it in the bundle in [`Picture::to_bundle`]'s form, which is
//! the pixels with their size before them.

/// The longest side of a picture.
pub const MAX_SIDE: u32 = 8192;
/// The most memory one picture may take: a 4K screen's worth, and some.
pub const MAX_BYTES: usize = 48 << 20;

/// What a picture in the bundle starts with.
const MAGIC: &[u8; 8] = b"MLEMPICT";
const HEADER: usize = 16;

/// Pixels, row after row, four bytes each: red, green, blue, alpha.
#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({}x{})", self.width, self.height)
    }
}

impl Picture {
    /// A picture of this size, or None if it would be too large or empty.
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        let bytes = checked_size(width, height)?;
        (rgba.len() == bytes).then_some(Self { width, height, rgba })
    }

    /// The colour and alpha at a pixel.
    pub fn at(&self, x: u32, y: u32) -> [u8; 4] {
        let at = (y as usize * self.width as usize + x as usize) * 4;
        [self.rgba[at], self.rgba[at + 1], self.rgba[at + 2], self.rgba[at + 3]]
    }

    /// As the bundle keeps it.
    pub fn to_bundle(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(HEADER + self.rgba.len());
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&self.width.to_le_bytes());
        bytes.extend_from_slice(&self.height.to_le_bytes());
        bytes.extend_from_slice(&self.rgba);
        bytes
    }

    /// The size of a picture in the bundle, without its pixels.
    pub fn bundled_size(bytes: &[u8]) -> Option<(u32, u32)> {
        let header = bytes.get(..HEADER)?;
        if &header[..8] != MAGIC {
            return None;
        }
        let width = u32::from_le_bytes(header[8..12].try_into().ok()?);
        let height = u32::from_le_bytes(header[12..16].try_into().ok()?);
        let size = checked_size(width, height)?;
        (bytes.len() == HEADER + size).then_some((width, height))
    }

    pub fn from_bundle(bytes: &[u8]) -> Option<Self> {
        let (width, height) = Self::bundled_size(bytes)?;
        Some(Self { width, height, rgba: bytes[HEADER..].to_vec() })
    }

    /// The size a BMP says it has, without decoding it.
    pub fn bmp_size(bytes: &[u8]) -> Option<(u32, u32)> {
        let header = Bmp::header(bytes).ok()?;
        Some((header.width, header.height))
    }

    /// Decodes a BMP as the firmware draws it (EDK2's `TranslateBmpToGopBlt`):
    /// 1, 4, 8, 16, 24 or 32 bits a pixel, uncompressed or with bit fields,
    /// every pixel opaque. From Catnip's decoder (catnip-ui's `bmp.rs`),
    /// which Catnip uses for the same picture.
    pub fn from_bmp(bytes: &[u8]) -> Result<Self, &'static str> {
        let header = Bmp::header(bytes)?;
        let Bmp { width, height, bpp, top_down, offset, masks, palette_at, colours_used } = header;
        let palette: Vec<[u8; 4]> = if bpp <= 8 {
            let count = if colours_used == 0 { 1usize << bpp } else { (colours_used as usize).min(256) };
            (0..count)
                .map(|i| bytes.get(palette_at + i * 4..palette_at + i * 4 + 4).map(|c| [c[2], c[1], c[0], 255]))
                .collect::<Option<_>>()
                .ok_or(BROKEN)?
        } else {
            Vec::new()
        };
        let stride = (u64::from(bpp) * u64::from(width)).div_ceil(32) as usize * 4;
        let data = bytes.get(offset..).ok_or(BROKEN)?;
        if data.len() < stride * height as usize {
            return Err("the BMP file is cut short");
        }
        let channels = masks.map(|(r, g, b)| (Channel::from_mask(r), Channel::from_mask(g), Channel::from_mask(b)));
        let mut rgba = Vec::new();
        rgba.try_reserve_exact(width as usize * height as usize * 4).map_err(|_| "out of memory")?;
        for y in 0..height as usize {
            let source = if top_down { y } else { height as usize - 1 - y };
            let row = &data[source * stride..(source + 1) * stride];
            for x in 0..width as usize {
                let pixel = match bpp {
                    1 | 4 | 8 => {
                        let bit = x * bpp as usize;
                        let byte = row[bit / 8];
                        let index = (byte >> (8 - bpp as usize - bit % 8)) & ((1u16 << bpp) - 1) as u8;
                        *palette.get(index as usize).ok_or(BROKEN)?
                    }
                    24 => [row[x * 3 + 2], row[x * 3 + 1], row[x * 3], 255],
                    _ => {
                        let value = if bpp == 16 { u16_at(row, x * 2) } else { u32_at(row, x * 4) }.ok_or(BROKEN)?;
                        match channels {
                            Some((r, g, b)) => [
                                r.map_or(0, |c| c.get(value)),
                                g.map_or(0, |c| c.get(value)),
                                b.map_or(0, |c| c.get(value)),
                                255,
                            ],
                            // Blue, green, red and a byte the firmware does not read.
                            None => [(value >> 16) as u8, (value >> 8) as u8, value as u8, 255],
                        }
                    }
                };
                rgba.extend_from_slice(&pixel);
            }
        }
        Ok(Self { width, height, rgba })
    }
}

const BROKEN: &str = "broken BMP file";

/// Bytes for a picture of this size, if it may have it.
fn checked_size(width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return None;
    }
    let bytes = width as usize * height as usize * 4;
    (bytes <= MAX_BYTES).then_some(bytes)
}

/// What a BMP's headers say.
struct Bmp {
    width: u32,
    height: u32,
    bpp: u32,
    top_down: bool,
    offset: usize,
    /// Red, green and blue as bit fields, for 16 and 32 bits a pixel.
    masks: Option<(u32, u32, u32)>,
    palette_at: usize,
    colours_used: u32,
}

impl Bmp {
    fn header(b: &[u8]) -> Result<Self, &'static str> {
        if !b.starts_with(b"BM") {
            return Err("not a BMP file");
        }
        let offset = u32_at(b, 10).ok_or(BROKEN)? as usize;
        let header = u32_at(b, 14).ok_or(BROKEN)? as usize;
        if !matches!(header, 40 | 52 | 56 | 108 | 124) {
            return Err("unsupported BMP header (OS/2 or very old)");
        }
        let width = u32_at(b, 18).ok_or(BROKEN)? as i32;
        let height = u32_at(b, 22).ok_or(BROKEN)? as i32;
        let top_down = height < 0;
        let bpp = u16_at(b, 28).ok_or(BROKEN)?;
        let compression = u32_at(b, 30).ok_or(BROKEN)?;
        let colours_used = u32_at(b, 46).ok_or(BROKEN)?;
        if width <= 0 || height == 0 || height == i32::MIN {
            return Err(BROKEN);
        }
        let (width, height) = (width as u32, height.unsigned_abs());
        if checked_size(width, height).is_none() {
            return Err("the BMP is too large");
        }
        if !matches!(bpp, 1 | 4 | 8 | 16 | 24 | 32) {
            return Err("unsupported BMP bit depth");
        }
        let masks = match compression {
            0 => None,
            3 | 6 => {
                let at = 14 + 40;
                Some((u32_at(b, at).ok_or(BROKEN)?, u32_at(b, at + 4).ok_or(BROKEN)?, u32_at(b, at + 8).ok_or(BROKEN)?))
            }
            _ => return Err("compressed BMP files are not supported"),
        };
        let masks = match (masks, bpp) {
            (Some(masks), 16 | 32) => Some(masks),
            (Some(_), _) => return Err(BROKEN),
            (None, 16) => Some((0x7C00, 0x03E0, 0x001F)),
            (None, _) => None,
        };
        let palette_at = 14 + header + if compression == 3 && header == 40 { 12 } else { 0 };
        Ok(Self { width, height, bpp, top_down, offset, masks, palette_at, colours_used })
    }
}

fn u16_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?)))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// One channel of a bit-field pixel: where it starts and how wide it is.
#[derive(Clone, Copy)]
struct Channel {
    shift: u32,
    bits: u32,
}

impl Channel {
    fn from_mask(mask: u32) -> Option<Self> {
        if mask == 0 {
            return None;
        }
        let shift = mask.trailing_zeros();
        let bits = (mask >> shift).trailing_ones();
        // A mask with holes is not a channel. (`bits` may be 32.)
        if (mask >> shift).checked_shr(bits).unwrap_or(0) != 0 {
            return None;
        }
        // Past 16 bits, the top 16 are plenty.
        let extra = bits.saturating_sub(16);
        Some(Self { shift: shift + extra, bits: bits - extra })
    }

    /// The channel's value in `pixel`, widened to 8 bits.
    fn get(self, pixel: u32) -> u8 {
        let max = (1u32 << self.bits) - 1;
        let value = (pixel >> self.shift) & max;
        ((value * 255 + max / 2) / max) as u8
    }
}

/// A BMP of `pixels`, `bpp` bits each, with a 40-byte header: for tests,
/// and the golden images' firmware logo.
pub fn bmp(width: i32, height: i32, bpp: u16, compression: u32, extra: &[u8], pixels: &[u8]) -> Vec<u8> {
    let offset = 14 + 40 + extra.len() as u32;
    let mut b = Vec::new();
    b.extend_from_slice(b"BM");
    b.extend_from_slice(&(offset + pixels.len() as u32).to_le_bytes());
    b.extend_from_slice(&[0; 4]);
    b.extend_from_slice(&offset.to_le_bytes());
    b.extend_from_slice(&40u32.to_le_bytes());
    b.extend_from_slice(&width.to_le_bytes());
    b.extend_from_slice(&height.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&bpp.to_le_bytes());
    b.extend_from_slice(&compression.to_le_bytes());
    b.extend_from_slice(&(pixels.len() as u32).to_le_bytes());
    b.extend_from_slice(&[0; 16]);
    b.extend_from_slice(extra);
    b.extend_from_slice(pixels);
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bmp_depths_bottom_up_and_top_down() {
        // 24 bits, bottom-up: the first row in the file is the last on screen.
        let file = bmp(1, 2, 24, 0, &[], &[0, 255, 0, 0, 0, 0, 255, 0]);
        let picture = Picture::from_bmp(&file).unwrap();
        assert_eq!((picture.at(0, 0), picture.at(0, 1)), ([255, 0, 0, 255], [0, 255, 0, 255]));
        let file = bmp(1, -2, 24, 0, &[], &[0, 255, 0, 0, 0, 0, 255, 0]);
        assert_eq!(Picture::from_bmp(&file).unwrap().at(0, 0), [0, 255, 0, 255]);
        // 32 bits: the fourth byte is not alpha, for the firmware.
        let file = bmp(1, 1, 32, 0, &[], &[10, 20, 30, 0]);
        assert_eq!(Picture::from_bmp(&file).unwrap().at(0, 0), [30, 20, 10, 255]);
        // 1 bit with a palette.
        let palette = [0, 0, 0, 0, 255, 255, 255, 0];
        let file = bmp(3, 1, 1, 0, &palette, &[0b1010_0000, 0, 0, 0]);
        let picture = Picture::from_bmp(&file).unwrap();
        assert_eq!([picture.at(0, 0), picture.at(1, 0)], [[255, 255, 255, 255], [0, 0, 0, 255]]);
        // 16 bits, 5-5-5.
        let file = bmp(1, 1, 16, 0, &[], &[0x00, 0x7C, 0, 0]);
        assert_eq!(Picture::from_bmp(&file).unwrap().at(0, 0), [255, 0, 0, 255]);
        assert_eq!(Picture::bmp_size(&file), Some((1, 1)));
    }

    #[test]
    fn broken_bmps_are_errors() {
        let good = bmp(2, 2, 24, 0, &[], &[0; 16]);
        assert!(Picture::from_bmp(&good).is_ok());
        for end in 0..good.len() {
            assert!(Picture::from_bmp(&good[..end]).is_err(), "cut at {end}");
        }
        assert!(Picture::from_bmp(&bmp(1, 1, 24, 1, &[], &[0; 4])).is_err(), "RLE");
        assert!(Picture::from_bmp(&bmp(0, 1, 24, 0, &[], &[])).is_err());
        assert!(Picture::from_bmp(&bmp(100_000, 1, 24, 0, &[], &[])).is_err());
        assert!(Picture::from_bmp(b"PNG").is_err());
    }

    #[test]
    fn the_bundle_keeps_the_pixels() {
        let picture = Picture::new(2, 1, vec![1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        let bytes = picture.to_bundle();
        assert_eq!(Picture::bundled_size(&bytes), Some((2, 1)));
        assert_eq!(Picture::from_bundle(&bytes), Some(picture));
        assert_eq!(Picture::from_bundle(&bytes[..bytes.len() - 1]), None);
        assert_eq!(Picture::from_bundle(b"MLEMPICT"), None);
        assert_eq!(Picture::new(0, 1, Vec::new()), None);
    }
}
