//! One picture of the screen: 8-bit RGB, as QEMU's `screendump` writes it.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;

use anyhow::{Context, Result, ensure};

#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// Row after row, three bytes a pixel.
    pub rgb: Vec<u8>,
}

/// A pixel's place, and its colour in each of two pictures.
pub type Pixel = ((u32, u32), [u8; 3], [u8; 3]);

/// How two pictures differ.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    /// How many pixels differ, or all of them when the sizes do.
    pub pixels: usize,
    /// The first that differs, row by row, and its colours in each.
    pub first: Option<Pixel>,
    /// When the sizes differ: this one's and the other's.
    pub sizes: Option<((u32, u32), (u32, u32))>,
}

impl Picture {
    /// One colour all over.
    pub fn solid(width: u32, height: u32, colour: [u8; 3]) -> Self {
        Self { width, height, rgb: colour.repeat(width as usize * height as usize) }
    }

    /// Reads a binary PPM (`P6`) with 8 bits a channel.
    pub fn from_ppm(bytes: &[u8]) -> Result<Self> {
        let mut rest = bytes.strip_prefix(b"P6").context("not a binary PPM")?;
        let mut header = [0u32; 3];
        for field in &mut header {
            // Whitespace, and comments to the end of their line.
            loop {
                match rest.first() {
                    Some(b) if b.is_ascii_whitespace() => rest = &rest[1..],
                    Some(b'#') => rest = rest.iter().position(|&b| b == b'\n').map_or(&[][..], |end| &rest[end..]),
                    _ => break,
                }
            }
            let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
            ensure!(digits > 0, "the PPM's header is cut short");
            *field = std::str::from_utf8(&rest[..digits])?.parse()?;
            rest = &rest[digits..];
        }
        let [width, height, max] = header;
        ensure!(max == 255, "the PPM has {max} levels a channel, not 255");
        // Exactly one whitespace character between the header and the pixels.
        rest = rest.get(1..).context("the PPM has no pixels")?;
        let size = width as usize * height as usize * 3;
        ensure!(rest.len() >= size, "the PPM has {} bytes of pixels, not {size}", rest.len());
        Ok(Self { width, height, rgb: rest[..size].to_vec() })
    }

    /// Reads a PNG.
    pub fn load(path: &Path) -> Result<Self> {
        let image = image::open(path).with_context(|| format!("reading {}", path.display()))?.into_rgb8();
        Ok(Self { width: image.width(), height: image.height(), rgb: image.into_raw() })
    }

    /// Writes it as a PNG.
    pub fn save(&self, path: &Path) -> Result<()> {
        let image = image::RgbImage::from_raw(self.width, self.height, self.rgb.clone())
            .context("a picture of the wrong size")?;
        image.save(path).with_context(|| format!("writing {}", path.display()))
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 3] {
        let at = (y as usize * self.width as usize + x as usize) * 3;
        [self.rgb[at], self.rgb[at + 1], self.rgb[at + 2]]
    }

    /// How it differs from `other`; None if it does not.
    pub fn compare(&self, other: &Self) -> Option<Difference> {
        if (self.width, self.height) != (other.width, other.height) {
            let sizes = Some(((self.width, self.height), (other.width, other.height)));
            return Some(Difference { pixels: self.rgb.len().max(other.rgb.len()) / 3, first: None, sizes });
        }
        if self.rgb == other.rgb {
            return None;
        }
        let mut pixels = 0;
        let mut first = None;
        for (i, (ours, theirs)) in self.rgb.as_chunks::<3>().0.iter().zip(other.rgb.as_chunks::<3>().0).enumerate() {
            if ours != theirs {
                pixels += 1;
                if first.is_none() {
                    let at = ((i % self.width as usize) as u32, (i / self.width as usize) as u32);
                    first = Some((at, *ours, *theirs));
                }
            }
        }
        Some(Difference { pixels, first, sizes: None })
    }

    /// Whether every pixel is this colour.
    pub fn is_solid(&self, colour: [u8; 3]) -> bool {
        self.rgb.as_chunks::<3>().0.iter().all(|pixel| *pixel == colour)
    }

    /// The colour most pixels have, and how many have it.
    pub fn most_common(&self) -> ([u8; 3], usize) {
        let mut counts: HashMap<[u8; 3], usize> = HashMap::new();
        for pixel in self.rgb.as_chunks::<3>().0 {
            *counts.entry(*pixel).or_default() += 1;
        }
        counts.into_iter().max_by_key(|&(colour, count)| (count, colour)).unwrap_or(([0; 3], 0))
    }

    /// A few words about it: "black", "#ff00ff all over", "#000000 and 2.1 % else".
    pub fn describe(&self) -> String {
        let (colour, count) = self.most_common();
        let all = (self.width as usize * self.height as usize).max(1);
        let name = hex(colour);
        match (count == all, colour) {
            (true, [0, 0, 0]) => "black".to_owned(),
            (true, _) => format!("{name} all over"),
            (false, _) => format!("{name} and {:.1} % else", 100.0 * (all - count) as f64 / all as f64),
        }
    }
}

impl fmt::Debug for Picture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Picture({}x{}, {})", self.width, self.height, self.describe())
    }
}

impl fmt::Display for Difference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(((w, h), (ow, oh))) = self.sizes {
            return write!(f, "it is {w}x{h}, not {ow}x{oh}");
        }
        write!(f, "{} pixels differ", self.pixels)?;
        if let Some(((x, y), ours, theirs)) = self.first {
            write!(f, ", the first at ({x}, {y}): {} instead of {}", hex(ours), hex(theirs))?;
        }
        Ok(())
    }
}

/// `#rrggbb`.
pub fn hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_qemu_writes() {
        let mut ppm = b"P6\n2 1\n255\n".to_vec();
        ppm.extend([255, 0, 255, 0, 0, 0]);
        let picture = Picture::from_ppm(&ppm).unwrap();
        assert_eq!((picture.width, picture.height), (2, 1));
        assert_eq!(picture.pixel(0, 0), [255, 0, 255]);
        assert_eq!(picture.pixel(1, 0), [0, 0, 0]);
    }

    #[test]
    fn reads_comments_and_refuses_short_files() {
        let mut ppm = b"P6 # QEMU\n1\n1 255 ".to_vec();
        ppm.extend([1, 2, 3]);
        assert_eq!(Picture::from_ppm(&ppm).unwrap().pixel(0, 0), [1, 2, 3]);
        assert!(Picture::from_ppm(b"P6\n2 2\n255\n\x00\x00\x00").is_err());
        assert!(Picture::from_ppm(b"P5\n1 1\n255\n\x00").is_err());
        assert!(Picture::from_ppm(b"P6\n1 1\n65535\n\x00\x00\x00\x00\x00\x00").is_err());
    }

    #[test]
    fn says_where_two_pictures_differ() {
        let black = Picture::solid(4, 2, [0; 3]);
        let mut other = black.clone();
        assert_eq!(black.compare(&other), None);
        other.rgb[(4 + 2) * 3] = 255;
        let difference = black.compare(&other).unwrap();
        assert_eq!(difference.pixels, 1);
        assert_eq!(difference.first, Some(((2, 1), [0, 0, 0], [255, 0, 0])));
        assert_eq!(difference.to_string(), "1 pixels differ, the first at (2, 1): #000000 instead of #ff0000");
        let small = Picture::solid(2, 2, [0; 3]);
        assert_eq!(black.compare(&small).unwrap().to_string(), "it is 4x2, not 2x2");
    }

    #[test]
    fn describes_itself() {
        assert_eq!(Picture::solid(3, 3, [0; 3]).describe(), "black");
        assert_eq!(Picture::solid(3, 3, [255, 0, 255]).describe(), "#ff00ff all over");
        let mut picture = Picture::solid(10, 10, [0; 3]);
        picture.rgb[0] = 9;
        assert_eq!(picture.describe(), "#000000 and 1.0 % else");
    }
}
