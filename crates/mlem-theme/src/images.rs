//! Pictures, made ready for an output: Slint's CPU renderer scales without
//! smoothing (docs/design/rendering.md, "Images and fonts"). Mrrp's, without
//! its cache: the renderer lives for one boot, and prepares each picture
//! once for each size of output.

use std::collections::HashMap;
use std::io::Cursor;
use std::rc::Rc;

use image::imageops::{self, FilterType};
use image::{DynamicImage, ImageBuffer, ImageDecoder, ImageReader, Limits, Pixel, RgbImage, Rgba, RgbaImage};
use mlem_core::config::theme::{Fit, Recipe};
use slint::{Image, SharedPixelBuffer};

use crate::{Monitor, Source};

/// The longest file that is read.
const LONGEST_FILE: usize = 64 << 20;

/// The longest side of a picture, and how much memory one may take. A small
/// file can claim to be enormous.
const LONGEST_SIDE: u32 = 16384;
const MOST_MEMORY: u64 = 512 << 20;

/// Makes pictures ready, and keeps them.
#[derive(Debug, Default)]
pub struct Images {
    /// For the next output of the same size.
    ready: HashMap<String, Image>,
    /// The last one that was decoded: it may be wanted in more than one way.
    decoded: Option<(String, Rc<DynamicImage>)>,
}

impl Images {
    /// The picture in one of the files of a layer of the theme. Without a
    /// `recipe` it stays as it is.
    pub fn file(
        &mut self,
        source: &Source,
        layer: usize,
        name: &str,
        recipe: Option<(&Recipe, Monitor)>,
    ) -> Result<Image, String> {
        let is_drawing = name.rsplit('.').next().is_some_and(|extension| extension.eq_ignore_ascii_case("svg"));
        let image = if is_drawing {
            // These are drawn anew in every size.
            match recipe {
                Some((recipe, _)) if recipe.blur > 0 => Err("an SVG cannot be blurred".to_owned()),
                _ => read(source, layer, name).and_then(|data| {
                    Image::load_from_svg_data(&data).map_err(|_| "this is no SVG that Slint can draw".to_owned())
                }),
            }
        } else {
            self.prepare(source, layer, name, recipe)
        };
        image.map_err(|e| format!("{name}: {e}"))
    }

    /// Forgets what was only needed while one theme was set up.
    pub fn settle(&mut self) {
        self.decoded = None;
    }

    fn prepare(
        &mut self,
        source: &Source,
        layer: usize,
        name: &str,
        recipe: Option<(&Recipe, Monitor)>,
    ) -> Result<Image, String> {
        let plan = recipe.map(|(recipe, monitor)| Plan::new(recipe, monitor)).unwrap_or_default();
        let key = format!("{layer}/{name} {plan:?}");
        if let Some(image) = self.ready.get(&key) {
            return Ok(image.clone());
        }
        let image: Image = plan.apply(&*self.decode(source, layer, name)?).into();
        self.ready.insert(key, image.clone());
        Ok(image)
    }

    fn decode(&mut self, source: &Source, layer: usize, name: &str) -> Result<Rc<DynamicImage>, String> {
        let key = format!("{layer}/{name}");
        if let Some((decoded, image)) = &self.decoded
            && *decoded == key
        {
            return Ok(image.clone());
        }
        let image = Rc::new(decode(&read(source, layer, name)?)?);
        self.decoded = Some((key, image.clone()));
        Ok(image)
    }
}

fn read(source: &Source, layer: usize, name: &str) -> Result<Vec<u8>, String> {
    let data = source.read(layer, name).map_err(|e| e.to_string())?;
    if data.len() > LONGEST_FILE {
        return Err(format!("the file is longer than {} MB", LONGEST_FILE >> 20));
    }
    Ok(data)
}

fn decode(data: &[u8]) -> Result<DynamicImage, String> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(LONGEST_SIDE);
    limits.max_image_height = Some(LONGEST_SIDE);
    limits.max_alloc = Some(MOST_MEMORY);
    let mut reader = ImageReader::new(Cursor::new(data)).with_guessed_format().map_err(|e| e.to_string())?;
    reader.limits(limits);
    let decode = || {
        let mut decoder = reader.into_decoder()?;
        let orientation = decoder.orientation()?;
        let mut image = DynamicImage::from_decoder(decoder)?;
        image.apply_orientation(orientation);
        Ok(image)
    };
    decode().map_err(|e: image::ImageError| e.to_string())
}

/// What to do with a picture, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Plan {
    size: Option<(u32, u32, Fit)>,
    /// How far a point spreads.
    sigma: f32,
}

impl Plan {
    fn new(recipe: &Recipe, monitor: Monitor) -> Self {
        let side = recipe.size.map(|size| ((size as f32 * monitor.scale).round() as u32).clamp(1, LONGEST_SIDE));
        let size = match (side, recipe.fit) {
            // The longer side, unless it is to cover a square.
            (Some(side), fit) => Some((side, side, fit.unwrap_or(Fit::Contain))),
            (None, Some(fit)) => Some((monitor.width.max(1), monitor.height.max(1), fit)),
            (None, None) => None,
        };
        Self { size, sigma: recipe.blur as f32 * monitor.scale / 2.0 }
    }

    fn apply(self, image: &DynamicImage) -> Pixels {
        match opaque(image) {
            Some(image) => Pixels::Opaque(self.apply_to(image)),
            // Otherwise the colour of what cannot be seen would come through.
            None => {
                let mut image = self.apply_to(premultiplied(image));
                // Scaling may have made a colour brighter than it can be.
                for Rgba([red, green, blue, alpha]) in image.pixels_mut() {
                    [red, green, blue].into_iter().for_each(|colour| *colour = (*colour).min(*alpha));
                }
                Pixels::Transparent(image)
            }
        }
    }

    fn apply_to<P: Pixel<Subpixel = u8> + 'static>(
        self,
        mut image: ImageBuffer<P, Vec<u8>>,
    ) -> ImageBuffer<P, Vec<u8>> {
        if let Some((width, height, fit)) = self.size {
            let ((x, y, part_w, part_h), to) = resized(image.dimensions(), (width, height), fit);
            if (part_w, part_h) != to || image.dimensions() != to {
                let part = imageops::crop_imm(&image, x, y, part_w, part_h);
                image = imageops::resize(&*part, to.0, to.1, FilterType::CatmullRom);
            }
        }
        if self.sigma > 0.0 { imageops::fast_blur(&image, self.sigma) } else { image }
    }
}

/// Which part of a picture to take, and how large it gets.
fn resized((width, height): (u32, u32), (wide, high): (u32, u32), fit: Fit) -> ((u32, u32, u32, u32), (u32, u32)) {
    let (w, h, wide_f, high_f) = (f64::from(width), f64::from(height), f64::from(wide), f64::from(high));
    let round = |length: f64, limit: u32| (length.round() as u32).clamp(1, limit.max(1));
    match fit {
        Fit::Cover => {
            let scale = (wide_f / w).max(high_f / h);
            let (part_w, part_h) = (round(wide_f / scale, width), round(high_f / scale, height));
            (((width - part_w) / 2, (height - part_h) / 2, part_w, part_h), (wide, high))
        }
        Fit::Contain => {
            let scale = (wide_f / w).min(high_f / h);
            ((0, 0, width, height), (round(w * scale, wide), round(h * scale, high)))
        }
    }
}

/// The picture without transparency, if it has none.
fn opaque(image: &DynamicImage) -> Option<RgbImage> {
    if image.color().has_alpha() && image.to_rgba8().pixels().any(|Rgba([.., alpha])| *alpha != u8::MAX) {
        return None;
    }
    Some(image.to_rgb8())
}

fn premultiplied(image: &DynamicImage) -> RgbaImage {
    let mut image = image.to_rgba8();
    for Rgba([red, green, blue, alpha]) in image.pixels_mut() {
        for colour in [red, green, blue] {
            *colour = (u16::from(*colour) * u16::from(*alpha) / 255) as u8;
        }
    }
    image
}

/// A picture that is ready.
#[derive(Debug, PartialEq)]
enum Pixels {
    Opaque(RgbImage),
    /// With the colours multiplied by the transparency.
    Transparent(RgbaImage),
}

impl From<Pixels> for Image {
    fn from(pixels: Pixels) -> Self {
        match pixels {
            Pixels::Opaque(image) => {
                let (width, height) = image.dimensions();
                Self::from_rgb8(SharedPixelBuffer::clone_from_slice(image.as_raw(), width, height))
            }
            Pixels::Transparent(image) => {
                let (width, height) = image.dimensions();
                Self::from_rgba8_premultiplied(SharedPixelBuffer::clone_from_slice(image.as_raw(), width, height))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use image::Rgb;

    use super::*;

    const MONITOR: Monitor = Monitor { width: 64, height: 36, scale: 2.0, primary: true };

    /// Left red, right green, and the lower half transparent if it can be.
    fn sample(width: u32, height: u32, see_through: bool) -> DynamicImage {
        let colour = |x| if x < width / 2 { [255, 0, 0] } else { [0, 255, 0] };
        if see_through {
            let alpha = |y| if y < height / 2 { 255 } else { 0 };
            RgbaImage::from_fn(width, height, |x, y| {
                let [red, green, blue] = colour(x);
                Rgba([red, green, blue, alpha(y)])
            })
            .into()
        } else {
            RgbImage::from_fn(width, height, |x, _| Rgb(colour(x))).into()
        }
    }

    #[test]
    fn what_fits_where() {
        let cover = |from, to| resized(from, to, Fit::Cover);
        assert_eq!(cover((200, 100), (100, 50)), ((0, 0, 200, 100), (100, 50)));
        assert_eq!(cover((200, 100), (100, 100)), ((50, 0, 100, 100), (100, 100)));
        assert_eq!(cover((1, 1), (3840, 2160)), ((0, 0, 1, 1), (3840, 2160)));
        let contain = |from, to| resized(from, to, Fit::Contain);
        assert_eq!(contain((200, 100), (100, 100)), ((0, 0, 200, 100), (100, 50)));
        assert_eq!(contain((1, 5000), (100, 100)), ((0, 0, 1, 5000), (1, 100)));
    }

    #[test]
    fn a_wallpaper_covers_the_output_and_a_logo_keeps_its_shape() {
        let image = sample(300, 100, false);
        let cover = Recipe { fit: Some(Fit::Cover), ..Recipe::default() };
        let Pixels::Opaque(wallpaper) = Plan::new(&cover, MONITOR).apply(&image) else { panic!("transparent") };
        assert_eq!(wallpaper.dimensions(), (64, 36));
        let logo = Recipe { size: Some(24), ..Recipe::default() };
        let Pixels::Opaque(logo) = Plan::new(&logo, MONITOR).apply(&image) else { panic!("transparent") };
        assert_eq!(logo.dimensions(), (48, 16), "the longer side is 24 logical pixels at scale 2");
    }

    #[test]
    fn what_is_transparent_leaves_no_colour_at_the_edge() {
        let small = Recipe { size: Some(8), ..Recipe::default() };
        let Pixels::Transparent(image) = Plan::new(&small, MONITOR).apply(&sample(100, 100, true)) else {
            panic!("opaque")
        };
        for Rgba([red, green, _, alpha]) in image.pixels() {
            assert!(red.max(green) <= alpha, "{red} {green} {alpha}");
        }
        let solid = DynamicImage::from(sample(8, 8, false).to_rgba8());
        assert!(matches!(Plan::default().apply(&solid), Pixels::Opaque(_)));
    }
}
