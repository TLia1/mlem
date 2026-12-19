//! The bridge frame (docs/design/handoff.md, "The bridge frame"): what is
//! on the screen when Mlem starts, described precisely enough to be drawn
//! again pixel for pixel. One colour, and at most one picture at a
//! rectangle, unscaled.
//!
//! [`decide`] takes it from the first source it believes: Catnip's
//! [`variable`], the firmware's logo from the [`bgrt`], or the theme's
//! colour. [`paint`] draws it with the formula Catnip draws its handoff
//! frame with ([`blend`]). [`record`] is what `mlemd` leaves for the
//! display manager.

pub mod bgrt;
pub mod record;
#[cfg(test)]
mod tests;
pub mod variable;

use crate::picture::Picture;
use crate::plain::Rgb;
use crate::sha256;

pub use bgrt::Bgrt;
pub use variable::{PictureSource, Placed, Rect, Variable};

/// Where the bridge frame came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Catnip,
    Firmware,
    /// Neither said anything Mlem believes: the theme's colour, and the
    /// screen may change visibly when Mlem draws.
    Theme,
}

impl Source {
    /// As the handoff record and the log name it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Catnip => "catnip",
            Self::Firmware => "firmware",
            Self::Theme => "theme",
        }
    }
}

/// Which picture: the BGRT's image, or one in the bundle, by the SHA-256
/// of its file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PictureRef {
    Bgrt,
    Bundle([u8; 32]),
}

/// The bridge frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bridge {
    pub source: Source,
    pub colour: Rgb,
    /// The mode it describes. On an output of another size the picture is
    /// centred, as Catnip does when it changes the mode.
    pub mode: Option<(u32, u32)>,
    pub picture: Option<(PictureRef, Rect)>,
}

impl Bridge {
    /// The theme's colour alone.
    pub fn colour(colour: Rgb) -> Self {
        Self { source: Source::Theme, colour, mode: None, picture: None }
    }

    /// Where its picture goes on an output of `size`: where it is, if the
    /// output has the mode it describes; in the middle on any other; and
    /// nowhere where it does not fit.
    pub fn place(&self, size: (u32, u32)) -> Option<(PictureRef, Rect)> {
        let (picture, rect) = self.picture?;
        if self.mode.is_none_or(|mode| mode == size) && rect.inside(size) {
            return Some((picture, rect));
        }
        Rect::centred(rect.size(), size).map(|rect| (picture, rect))
    }

    /// For the log: "Catnip's: #1e1e2e, with its picture 200x200 at 540,300, in 1280x800".
    pub fn describe(&self) -> String {
        let source = match self.source {
            Source::Catnip => "Catnip's",
            Source::Firmware => "the firmware's",
            Source::Theme => "the theme's colour",
        };
        let mut text = format!("{source}: {}", hex(self.colour));
        match self.picture {
            Some((PictureRef::Bgrt, rect)) => text.push_str(&format!(", with the firmware's logo, {rect}")),
            Some((PictureRef::Bundle(sha), rect)) => {
                text.push_str(&format!(", with the picture {}…, {rect}", &sha256::hex(&sha)[..12]));
            }
            None => {}
        }
        if let Some((width, height)) = self.mode {
            text.push_str(&format!(", in {width}x{height}"));
        }
        text
    }
}

/// What [`decide`] knows.
#[derive(Debug, Clone, Copy)]
pub struct Facts<'a> {
    /// Catnip's variable, if there is one: what it says, or why it is not believed.
    pub variable: Option<Result<Variable, variable::Problem>>,
    pub bgrt: Option<Bgrt>,
    /// The BGRT's image, when it could be read: its SHA-256 and its size.
    pub bgrt_image: Option<([u8; 32], (u32, u32))>,
    /// The pictures in the bundle: the SHA-256 of each one's file, and its size.
    pub bundled: &'a [([u8; 32], (u32, u32))],
    /// The size of the mode that is lit, if Mlem found one lit.
    pub lit: Option<(u32, u32)>,
    /// `handoff.catnip` and `handoff.firmware_logo`.
    pub believe_catnip: bool,
    pub firmware_logo: bool,
    /// The theme's background colour.
    pub colour: Rgb,
}

/// The bridge frame, and why each source before the one taken was not
/// believed, for the log (docs/design/robustness.md, "Logging").
pub fn decide(facts: &Facts<'_>) -> (Bridge, Vec<String>) {
    let mut doubts = Vec::new();
    if let Some(bridge) = from_catnip(facts, &mut doubts) {
        return (bridge, doubts);
    }
    if let Some(bridge) = from_firmware(facts, &mut doubts) {
        return (bridge, doubts);
    }
    (Bridge::colour(facts.colour), doubts)
}

fn from_catnip(facts: &Facts<'_>, doubts: &mut Vec<String>) -> Option<Bridge> {
    if !facts.believe_catnip {
        doubts.push("Catnip's handoff variable is not read: handoff.catnip = false".to_owned());
        return None;
    }
    let variable = match facts.variable? {
        Ok(variable) => variable,
        Err(problem) => {
            doubts.push(format!("Catnip's handoff variable is not believed: {problem}"));
            return None;
        }
    };
    if let Some(lit) = facts.lit
        && lit != variable.mode
    {
        doubts.push(format!(
            "Catnip's handoff variable is about {}x{}, and {}x{} is lit",
            variable.mode.0, variable.mode.1, lit.0, lit.1
        ));
        return None;
    }
    let picture = variable.picture.and_then(|placed| {
        let (picture, size) = match placed.source {
            PictureSource::FirmwareLogo => {
                let Some((_, size)) = facts.bgrt_image.filter(|(sha, _)| *sha == placed.sha256) else {
                    doubts.push("Catnip drew the firmware's logo, and the BGRT's image is not the same".to_owned());
                    return None;
                };
                (PictureRef::Bgrt, size)
            }
            PictureSource::Theme => {
                let Some((_, size)) = facts.bundled.iter().find(|(sha, _)| *sha == placed.sha256) else {
                    doubts.push(format!(
                        "Catnip's picture {}… is not in the bundle: the bridge frame is its colour alone",
                        &sha256::hex(&placed.sha256)[..12]
                    ));
                    return None;
                };
                (PictureRef::Bundle(placed.sha256), *size)
            }
        };
        if size != placed.rect.size() {
            doubts.push(format!(
                "Catnip's picture is {}x{}, and the one Mlem has is {}x{}",
                placed.rect.width, placed.rect.height, size.0, size.1
            ));
            return None;
        }
        Some((picture, placed.rect))
    });
    Some(Bridge { source: Source::Catnip, colour: variable.colour, mode: Some(variable.mode), picture })
}

fn from_firmware(facts: &Facts<'_>, doubts: &mut Vec<String>) -> Option<Bridge> {
    if !facts.firmware_logo {
        doubts.push("the firmware's logo is not used: handoff.firmware_logo = false".to_owned());
        return None;
    }
    let Some(bgrt) = facts.bgrt else {
        doubts.push("the firmware has no BGRT".to_owned());
        return None;
    };
    if let Some(doubt) = bgrt.doubt() {
        doubts.push(format!("the firmware's logo is not used: {doubt}"));
        return None;
    }
    let Some((_, size)) = facts.bgrt_image else {
        doubts.push("the firmware's logo is not used: its image cannot be read".to_owned());
        return None;
    };
    let rect = Rect { x: bgrt.x, y: bgrt.y, width: size.0, height: size.1 };
    if let Some(lit) = facts.lit
        && !rect.inside(lit)
    {
        doubts.push(format!("the firmware's logo, {rect}, is not inside {}x{}, which is lit", lit.0, lit.1));
        return None;
    }
    Some(Bridge {
        source: Source::Firmware,
        colour: Rgb(0, 0, 0),
        mode: facts.lit,
        picture: Some((PictureRef::Bgrt, rect)),
    })
}

/// The one formula of Catnip and Mlem, for each of red, green and blue:
/// 8-bit sRGB, not premultiplied, no gamma, rounded.
pub fn blend(picture: u8, alpha: u8, colour: u8) -> u8 {
    let (picture, alpha, colour) = (u32::from(picture), u32::from(alpha), u32::from(colour));
    ((picture * alpha + colour * (255 - alpha) + 127) / 255) as u8
}

/// Draws the bridge frame into an `XRGB8888` frame of `width` by `height`,
/// `pitch` bytes a row: `colour` everywhere, and `picture` with its top
/// left corner at `at`, cut where it leaves the frame.
pub fn paint(
    colour: Rgb,
    picture: Option<(&Picture, (u32, u32))>,
    frame: &mut [u8],
    width: u32,
    height: u32,
    pitch: usize,
) {
    let fill = [colour.2, colour.1, colour.0, 0];
    for row in frame.chunks_mut(pitch).take(height as usize) {
        for pixel in row[..width as usize * 4].as_chunks_mut::<4>().0 {
            *pixel = fill;
        }
    }
    let Some((picture, (x0, y0))) = picture else { return };
    let columns = picture.width.min(width.saturating_sub(x0));
    let rows = picture.height.min(height.saturating_sub(y0));
    for y in 0..rows {
        let row = (y0 + y) as usize * pitch;
        for x in 0..columns {
            let [r, g, b, a] = picture.at(x, y);
            let at = row + (x0 + x) as usize * 4;
            frame[at..at + 4].copy_from_slice(&[
                blend(b, a, colour.2),
                blend(g, a, colour.1),
                blend(r, a, colour.0),
                0,
            ]);
        }
    }
}

/// The bridge frame as RGB, three bytes a pixel: for golden images, and to
/// compare with Catnip's frame.
pub fn rgb(colour: Rgb, picture: Option<(&Picture, (u32, u32))>, width: u32, height: u32) -> Vec<u8> {
    let mut frame = vec![0; width as usize * height as usize * 4];
    paint(colour, picture, &mut frame, width, height, width as usize * 4);
    frame.as_chunks::<4>().0.iter().flat_map(|&[b, g, r, _]| [r, g, b]).collect()
}

/// `#rrggbb`.
pub fn hex(colour: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", colour.0, colour.1, colour.2)
}
