//! `XRGB8888`, as the screens take it, and the entry's fade
//! (docs/design/rendering.md, "Loading a theme").

use mlem_core::renderer::Rect;
use slint::platform::software_renderer::{PremultipliedRgbaColor, TargetPixel};

/// One pixel: blue, green, red and nothing, as a little-endian `u32`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(transparent)]
pub struct Xrgb(pub u32);

impl Xrgb {
    pub const fn new(red: u8, green: u8, blue: u8) -> Self {
        Self(u32::from_le_bytes([blue, green, red, 0]))
    }

    pub fn rgb(self) -> [u8; 3] {
        let [blue, green, red, _] = self.0.to_le_bytes();
        [red, green, blue]
    }
}

/// An output's memory as pixels. It is mapped at the start of a page, so
/// the pixels are where they should be.
pub fn as_pixels(bytes: &mut [u8]) -> &mut [Xrgb] {
    let whole = bytes.len() / 4 * 4;
    bytemuck::cast_slice_mut(&mut bytes[..whole])
}

/// Blending as in Mrrp's greeter (`crates/mrrp-greeter/src/pixels.rs` there).
impl TargetPixel for Xrgb {
    fn blend(&mut self, color: PremultipliedRgbaColor) {
        let rest = u32::from(u8::MAX - color.alpha);
        let below = scale(self.0, rest);
        let [blue, green, red, _] = below.to_le_bytes();
        *self = Self::from_rgb(
            red.saturating_add(color.red),
            green.saturating_add(color.green),
            blue.saturating_add(color.blue),
        );
    }

    fn from_rgb(red: u8, green: u8, blue: u8) -> Self {
        Self::new(red, green, blue)
    }
}

/// Each colour of a pixel times `by`/255, rounded, two at a time.
fn scale(pixel: u32, by: u32) -> u32 {
    let pair = |pair: u32| {
        let product = pair * by + 0x0080_0080;
        ((product + ((product >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff
    };
    pair(pixel & 0x00ff_00ff) | (pair((pixel >> 8) & 0x00ff_00ff) << 8)
}

/// `before` and `after` mixed: `amount` of 255 of `after`.
pub fn mix(before: Xrgb, after: Xrgb, amount: u8) -> Xrgb {
    let amount = u32::from(amount);
    Xrgb(scale(before.0, 255 - amount).wrapping_add(scale(after.0, amount)))
}

/// A picture of `width` by `height`, row after row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<Xrgb>,
}

impl Frame {
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height, pixels: vec![Xrgb::default(); width as usize * height as usize] }
    }

    /// The same as `bytes`, an `XRGB8888` frame of `pitch` bytes a row.
    pub fn from_xrgb(width: u32, height: u32, bytes: &[u8], pitch: usize) -> Self {
        let mut frame = Self::new(width, height);
        for (row, line) in frame.pixels.chunks_mut(width as usize).zip(bytes.chunks(pitch)) {
            let line = &line[..width as usize * 4];
            for (pixel, bytes) in row.iter_mut().zip(line.as_chunks::<4>().0) {
                *pixel = Xrgb(u32::from_le_bytes(*bytes));
            }
        }
        frame
    }

    /// A part of it, as Slint's picture: opaque, three bytes a pixel.
    pub fn crop(&self, rect: Rect) -> Option<slint::Image> {
        let rect = rect.clipped(self.width, self.height)?;
        let mut buffer = slint::SharedPixelBuffer::<slint::Rgb8Pixel>::new(rect.width, rect.height);
        let pixels = buffer.make_mut_slice();
        for y in 0..rect.height {
            let from = (rect.y + y) as usize * self.width as usize + rect.x as usize;
            let row = &self.pixels[from..from + rect.width as usize];
            for (x, pixel) in row.iter().enumerate() {
                let [red, green, blue] = pixel.rgb();
                pixels[y as usize * rect.width as usize + x] = slint::Rgb8Pixel { r: red, g: green, b: blue };
            }
        }
        Some(slint::Image::from_rgb8(buffer))
    }
}

/// Copies `rects` of `from` into `to`, which has `stride` pixels a row.
pub fn copy(from: &Frame, to: &mut [Xrgb], stride: usize, rects: &[Rect]) {
    for rect in rects.iter().filter_map(|rect| rect.clipped(from.width, from.height)) {
        for y in rect.y..rect.y + rect.height {
            let source = y as usize * from.width as usize + rect.x as usize;
            let target = y as usize * stride + rect.x as usize;
            let length = rect.width as usize;
            to[target..target + length].copy_from_slice(&from.pixels[source..source + length]);
        }
    }
}

/// Writes `before` and `after` mixed into `to`, all of it.
pub fn fade(before: &Frame, after: &Frame, amount: u8, to: &mut [Xrgb], stride: usize) {
    for (y, (old, new)) in
        before.pixels.chunks(before.width as usize).zip(after.pixels.chunks(after.width as usize)).enumerate()
    {
        let row = &mut to[y * stride..y * stride + after.width as usize];
        for ((pixel, old), new) in row.iter_mut().zip(old).zip(new) {
            *pixel = mix(*old, *new, amount);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mix_goes_from_one_to_the_other() {
        let (black, white) = (Xrgb::new(0, 0, 0), Xrgb::new(255, 255, 255));
        assert_eq!(mix(black, white, 0), black);
        assert_eq!(mix(black, white, 255), white);
        assert_eq!(mix(Xrgb::new(10, 200, 30), Xrgb::new(10, 200, 30), 77), Xrgb::new(10, 200, 30));
        assert_eq!(mix(black, Xrgb::new(200, 100, 50), 128).rgb(), [100, 50, 25]);
    }

    #[test]
    fn a_part_of_a_frame() {
        let mut frame = Frame::new(4, 3);
        frame.pixels[6] = Xrgb::new(1, 2, 3);
        let image = frame.crop(Rect { x: 1, y: 1, width: 10, height: 10 }).unwrap();
        assert_eq!((image.size().width, image.size().height), (3, 2));
        let mut to = vec![Xrgb::default(); 5 * 3];
        copy(&frame, &mut to, 5, &[Rect { x: 2, y: 1, width: 1, height: 1 }]);
        assert_eq!(to[7], Xrgb::new(1, 2, 3));
        assert_eq!(to.iter().filter(|pixel| **pixel != Xrgb::default()).count(), 1);
    }
}
