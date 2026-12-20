//! The plain look (docs/design/rendering.md, "The plain look"): what
//! `mlemd` draws by itself, with an embedded font and no renderer. M1 has
//! the prompt, M2 Plymouth's messages and the colours of `[plain]`, M3 the
//! bridge frame under all of it.
//!
//! On the bridge frame: the disk's name, a field with a dot for each
//! character, and a line under it for a wrong passphrase, Caps Lock, or the
//! check. The prompt goes below the bridge frame's picture if it would
//! cover it, and the picture is left out if there is no room. Plymouth's
//! messages at the bottom. A token that waits to be touched has its
//! message and no field (M5).

use fontdue::{Font, FontSettings};
use mlem_core::ask::Kind;
use mlem_core::config::{self, Feedback};
use mlem_core::handoff;
use mlem_core::picture::Picture;
use mlem_core::plain::{DIM, ERROR, Rgb, WARNING, mix};
use mlem_core::{PromptView, View};
use mlem_sys::kms::Canvas;

/// Inter, cut down by Catnip to Latin and some punctuation (fonts/README.md).
const FONT: &[u8] = include_bytes!("../fonts/Inter-Regular.subset.ttf");

/// Sizes in logical pixels (docs/design/rendering.md: as Catnip's).
const TITLE: f32 = 26.0;
const BODY: f32 = 17.0;
const FIELD_WIDTH: f32 = 360.0;
const FIELD_HEIGHT: f32 = 44.0;
const BORDER: f32 = 2.0;
const DOT: f32 = 4.5;
const DOT_STEP: f32 = 15.0;
const GAP: f32 = 18.0;

/// The bridge frame on an output: its colour, and its picture with the
/// place of its top left corner.
pub type Bridge<'a> = (Rgb, Option<(&'a Picture, (u32, u32))>);

pub struct Plain {
    font: Font,
    text: Rgb,
    /// A dot for each character typed.
    dots: bool,
}

impl std::fmt::Debug for Plain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Plain")
    }
}

impl Default for Plain {
    fn default() -> Self {
        Self::new()
    }
}

impl Plain {
    pub fn new() -> Self {
        Self::with(&config::Config::default())
    }

    /// With the colours of `[plain]` and `unlock.feedback`.
    pub fn with(config: &config::Config) -> Self {
        let settings = FontSettings { scale: 40.0, ..FontSettings::default() };
        Self {
            font: Font::from_bytes(FONT, settings).expect("the embedded font is a font"),
            text: config.plain.text,
            dots: config.unlock.feedback == Feedback::Dots,
        }
    }

    /// Draws `view` over the bridge frame: its colour, and its picture with
    /// where it goes. `echoed` is what was typed, for a question whose
    /// answer may be shown; it is None for every other.
    pub fn paint(&self, canvas: Canvas<'_>, view: &View, echoed: Option<&str>, bridge: Bridge<'_>) {
        let mut frame =
            Frame { pixels: canvas.pixels, width: canvas.width, height: canvas.height, pitch: canvas.pitch };
        let (colour, mut picture) = bridge;
        let mut field_y = None;
        if let Some(prompt) = &view.prompt {
            let middle = self.field_y(&frame, prompt, None);
            field_y = Some(middle);
            if let Some((shown, (_, y))) = picture {
                let (top, bottom) = self.extent(&frame, prompt, middle);
                let (picture_top, picture_bottom) = (y as f32, (y + shown.height) as f32);
                if bottom > picture_top && top < picture_bottom {
                    // Below the picture, or without it.
                    match Some(self.field_y(&frame, prompt, Some(picture_bottom)))
                        .filter(|below| self.extent(&frame, prompt, *below).1 <= frame.height as f32)
                    {
                        Some(below) => field_y = Some(below),
                        None => picture = None,
                    }
                }
            }
        }
        handoff::paint(colour, picture, frame.pixels, frame.width, frame.height, frame.pitch);
        if let (Some(prompt), Some(field_y)) = (&view.prompt, field_y) {
            self.prompt(&mut frame, prompt, echoed, field_y);
        }
        self.messages(&mut frame, &view.messages);
    }

    /// Where the field's top goes: in the middle of the screen, or, with
    /// `below`, far enough below that line that the title clears it.
    fn field_y(&self, frame: &Frame<'_>, prompt: &PromptView, below: Option<f32>) -> f32 {
        let scale = scale(frame.height);
        let field_height = FIELD_HEIGHT * scale;
        let middle = ((frame.height as f32 - field_height) / 2.0).round();
        match below {
            None => middle,
            Some(line) => {
                let above = self.extent(frame, prompt, 0.0).0;
                (line + GAP * scale - above).round()
            }
        }
    }

    /// The top and the bottom of the prompt, title to last note, with its
    /// field's top at `field_y`.
    fn extent(&self, frame: &Frame<'_>, prompt: &PromptView, field_y: f32) -> (f32, f32) {
        let scale = scale(frame.height);
        let (title_size, body_size) = (TITLE * scale, BODY * scale);
        let top = field_y - GAP * scale - self.line_height(body_size) - self.line_height(title_size);
        let notes = notes(prompt).len() as f32;
        let bottom = field_y + FIELD_HEIGHT * scale + GAP * scale + notes * self.line_height(body_size) * 1.3;
        (top, bottom)
    }

    /// The newest at the bottom, the older ones above it.
    fn messages(&self, frame: &mut Frame<'_>, messages: &[String]) {
        let scale = scale(frame.height);
        let size = BODY * scale;
        let mut y = frame.height as f32 - 2.0 * GAP * scale - self.descent(size);
        for message in messages.iter().rev() {
            self.text_centred(frame, message, size, y, frame.width as f32, self.text);
            y -= self.line_height(size) * 1.3;
        }
    }

    fn prompt(&self, frame: &mut Frame<'_>, prompt: &PromptView, echoed: Option<&str>, field_y: f32) {
        let scale = scale(frame.height);
        let width = frame.width as f32;
        let field_width = (FIELD_WIDTH * scale).min(width - 2.0 * GAP * scale);
        let field_height = FIELD_HEIGHT * scale;
        let title_size = TITLE * scale;
        let body_size = BODY * scale;

        let title = title(prompt);
        let notes = notes(prompt);

        // The title above the field, the notes below.
        let field_x = ((width - field_width) / 2.0).round();
        let title_y = field_y - GAP * scale - self.line_height(body_size) - self.descent(title_size);
        self.text_centred(frame, &title, title_size, title_y, width, self.text);
        let label = label(prompt);
        if !label.is_empty() {
            let label_y = field_y - GAP * scale * 0.5 - self.descent(body_size);
            self.text_centred(frame, label, body_size, label_y, width, DIM);
        }

        // Nothing is typed for a token: its message is all there is.
        if prompt.kind == Kind::Touch {
            return;
        }
        frame.outline(field_x, field_y, field_width, field_height, (BORDER * scale).max(1.0), DIM);
        let inner_x = field_x + 16.0 * scale;
        let middle = field_y + field_height / 2.0;
        let mut right = field_x + field_width - 14.0 * scale;
        if let Some(layout) = &prompt.layout {
            let tag_width = self.width(layout, body_size);
            right -= tag_width;
            self.text(frame, layout, body_size, right, self.baseline_centred(body_size, middle), DIM);
            right -= 12.0 * scale;
        }
        match echoed.filter(|_| prompt.echo) {
            Some(echoed) => {
                // The end of it, if it is too long.
                let mut shown = echoed;
                while self.width(shown, body_size) > right - inner_x {
                    let mut chars = shown.chars();
                    chars.next();
                    shown = chars.as_str();
                }
                self.text(frame, shown, body_size, inner_x, self.baseline_centred(body_size, middle), self.text);
            }
            None if self.dots => {
                let room = ((right - inner_x) / (DOT_STEP * scale)).floor().max(0.0) as u32;
                for index in 0..prompt.length.min(room) {
                    let x = inner_x + DOT * scale + index as f32 * DOT_STEP * scale;
                    frame.dot(x, middle, DOT * scale, self.text);
                }
            }
            // `unlock.feedback = "none"`: nothing shows how much was typed.
            None => {}
        }

        let mut y = field_y + field_height + GAP * scale + self.ascent(body_size);
        for (note, colour) in notes {
            self.text_centred(frame, &note, body_size, y, width, colour);
            y += self.line_height(body_size) * 1.3;
        }
    }

    fn ascent(&self, size: f32) -> f32 {
        self.font.horizontal_line_metrics(size).map_or(size * 0.8, |metrics| metrics.ascent)
    }

    fn descent(&self, size: f32) -> f32 {
        self.font.horizontal_line_metrics(size).map_or(size * 0.2, |metrics| -metrics.descent)
    }

    fn line_height(&self, size: f32) -> f32 {
        self.ascent(size) + self.descent(size)
    }

    /// The baseline that centres a line on `middle`.
    fn baseline_centred(&self, size: f32, middle: f32) -> f32 {
        middle + (self.ascent(size) - self.descent(size)) / 2.0
    }

    fn width(&self, text: &str, size: f32) -> f32 {
        let mut width = 0.0;
        let mut previous = None;
        for c in text.chars() {
            if let Some(previous) = previous {
                width += self.font.horizontal_kern(previous, c, size).unwrap_or(0.0);
            }
            width += self.font.metrics(c, size).advance_width;
            previous = Some(c);
        }
        width
    }

    /// A line centred across the frame, shortened with an ellipsis to fit.
    fn text_centred(&self, frame: &mut Frame<'_>, text: &str, size: f32, baseline: f32, width: f32, colour: Rgb) {
        let room = width - 2.0 * GAP;
        let mut text = text.to_owned();
        if self.width(&text, size) > room {
            while !text.is_empty() && self.width(&format!("{text}…"), size) > room {
                text.pop();
            }
            text.push('…');
        }
        let x = ((width - self.width(&text, size)) / 2.0).round();
        self.text(frame, &text, size, x, baseline, colour);
    }

    fn text(&self, frame: &mut Frame<'_>, text: &str, size: f32, x: f32, baseline: f32, colour: Rgb) {
        let mut pen = x;
        let mut previous = None;
        for c in text.chars() {
            if let Some(previous) = previous {
                pen += self.font.horizontal_kern(previous, c, size).unwrap_or(0.0);
            }
            let (metrics, coverage) = self.font.rasterize(c, size);
            let left = (pen + metrics.xmin as f32).round() as i64;
            let top = (baseline - metrics.ymin as f32 - metrics.height as f32).round() as i64;
            for row in 0..metrics.height {
                for column in 0..metrics.width {
                    let alpha = coverage[row * metrics.width + column];
                    frame.blend(left + column as i64, top + row as i64, colour, alpha);
                }
            }
            pen += metrics.advance_width;
            previous = Some(c);
        }
    }
}

/// The lines under the field, with their colours.
fn notes(prompt: &PromptView) -> Vec<(String, Rgb)> {
    let mut notes: Vec<(String, Rgb)> = Vec::new();
    if prompt.checking {
        notes.push(("Checking…".to_owned(), DIM));
    } else if prompt.failed > 0 {
        notes.push((format!("Wrong {}, try again", noun(prompt.kind)), ERROR));
    }
    if prompt.caps_lock {
        notes.push(("Caps Lock is on".to_owned(), WARNING));
    }
    if prompt.waiting > 0 {
        let disks = if prompt.waiting == 1 { "One more disk waits" } else { "More disks wait" };
        notes.push((disks.to_owned(), DIM));
    }
    notes
}

/// The disk's name, or systemd's question without its colon.
fn title(prompt: &PromptView) -> String {
    match &prompt.target {
        Some(target) => target.clone(),
        None => prompt.message.trim().trim_end_matches(':').to_owned(),
    }
}

/// What the field is for, when the title is the disk's name.
fn label(prompt: &PromptView) -> &'static str {
    if prompt.target.is_none() {
        return "";
    }
    match prompt.kind {
        Kind::Passphrase => "Passphrase",
        Kind::RecoveryKey => "Recovery key",
        Kind::Pin => "PIN",
        Kind::Question | Kind::Touch => "",
    }
}

fn noun(kind: Kind) -> &'static str {
    match kind {
        Kind::Passphrase => "passphrase",
        Kind::RecoveryKey => "recovery key",
        Kind::Pin => "PIN",
        Kind::Question => "answer",
        Kind::Touch => "token",
    }
}

/// Catnip's logical pixels: 1 up to 1200 pixels tall, 1.5 up to 1800, 2 above.
pub fn scale(height: u32) -> f32 {
    match height {
        0..=1200 => 1.0,
        1201..=1800 => 1.5,
        _ => 2.0,
    }
}

/// `XRGB8888`, little-endian: blue, green, red, nothing.
struct Frame<'a> {
    pixels: &'a mut [u8],
    width: u32,
    height: u32,
    pitch: usize,
}

impl Frame<'_> {
    /// Puts `colour` over the pixel with `alpha` of 255.
    fn blend(&mut self, x: i64, y: i64, colour: Rgb, alpha: u8) {
        if alpha == 0 || x < 0 || y < 0 || x >= i64::from(self.width) || y >= i64::from(self.height) {
            return;
        }
        let at = y as usize * self.pitch + x as usize * 4;
        let Some(pixel) = self.pixels.get_mut(at..at + 4) else { return };
        for (channel, value) in pixel[..3].iter_mut().zip([colour.2, colour.1, colour.0]) {
            *channel = mix(*channel, value, alpha);
        }
    }

    /// A rectangle's outline, `thickness` wide, inside the rectangle.
    fn outline(&mut self, x: f32, y: f32, width: f32, height: f32, thickness: f32, colour: Rgb) {
        let (x0, y0) = (x.round() as i64, y.round() as i64);
        let (x1, y1) = ((x + width).round() as i64, (y + height).round() as i64);
        let t = thickness.round().max(1.0) as i64;
        for py in y0..y1 {
            for px in x0..x1 {
                if py < y0 + t || py >= y1 - t || px < x0 + t || px >= x1 - t {
                    self.blend(px, py, colour, 255);
                }
            }
        }
    }

    /// A filled circle with a soft edge.
    fn dot(&mut self, cx: f32, cy: f32, radius: f32, colour: Rgb) {
        let reach = radius.ceil() as i64 + 1;
        let (x, y) = (cx.round() as i64, cy.round() as i64);
        for py in y - reach..=y + reach {
            for px in x - reach..=x + reach {
                let dx = px as f32 + 0.5 - cx;
                let dy = py as f32 + 0.5 - cy;
                let coverage = (radius + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
                self.blend(px, py, colour, (coverage * 255.0).round() as u8);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use mlem_core::plain::{BACKGROUND, CONSOLE, TEXT};

    use super::*;

    fn view(length: u32) -> View {
        View {
            prompt: Some(PromptView {
                kind: Kind::Passphrase,
                message: "Please enter passphrase for disk mlem-vm (root):".to_owned(),
                target: Some("mlem-vm (root)".to_owned()),
                length,
                echo: false,
                failed: 1,
                checking: false,
                caps_lock: true,
                layout: Some("fr".to_owned()),
                not_after: None,
                waiting: 1,
            }),
            ..View::default()
        }
    }

    fn paint(width: u32, height: u32, view: &View) -> Vec<u8> {
        paint_with(&Plain::new(), width, height, view)
    }

    fn paint_with(plain: &Plain, width: u32, height: u32, view: &View) -> Vec<u8> {
        paint_on(plain, width, height, view, (BACKGROUND, None))
    }

    fn paint_on(plain: &Plain, width: u32, height: u32, view: &View, bridge: Bridge<'_>) -> Vec<u8> {
        let pitch = width as usize * 4 + 64;
        let mut pixels = vec![0x5a; pitch * height as usize];
        let canvas = Canvas { pixels: &mut pixels, width, height, pitch };
        plain.paint(canvas, view, None, bridge);
        pixels
    }

    fn pixels(frame: &[u8], width: u32, pitch: usize) -> impl Iterator<Item = Rgb> + '_ {
        frame.chunks(pitch).flat_map(move |row| row[..width as usize * 4].chunks(4).map(|p| Rgb(p[2], p[1], p[0])))
    }

    #[test]
    fn draws_a_prompt_in_its_own_colours() {
        let (width, height) = (1280, 800);
        let frame = paint(width, height, &view(5));
        let pitch = width as usize * 4 + 64;
        let colours: Vec<Rgb> = pixels(&frame, width, pitch).collect();
        assert!(colours.contains(&TEXT) && colours.contains(&ERROR) && colours.contains(&WARNING));
        assert!(colours.iter().all(|colour| !CONSOLE.contains(colour)), "a console colour");
        // The padding after each row is left alone.
        assert!(frame.chunks(pitch).all(|row| row[width as usize * 4..].iter().all(|byte| *byte == 0x5a)));
    }

    #[test]
    fn a_dot_for_each_character() {
        let (width, height) = (1024, 768);
        let pitch = width as usize * 4 + 64;
        let count = |frame: &[u8]| pixels(frame, width, pitch).filter(|colour| *colour == TEXT).count();
        let none = count(&paint(width, height, &view(0)));
        let three = count(&paint(width, height, &view(3)));
        let four = count(&paint(width, height, &view(4)));
        assert!(three > none && four > three);
        assert_eq!(four - three, three - count(&paint(width, height, &view(2))), "dots of one size");
        // Black with no prompt.
        assert!(pixels(&paint(width, height, &View::default()), width, pitch).all(|colour| colour == BACKGROUND));
    }

    #[test]
    fn the_settings_colours_and_no_dots() {
        let (width, height) = (1024, 768);
        let pitch = width as usize * 4 + 64;
        let mut config = config::Config::default();
        config.plain.text = Rgb(200, 100, 50);
        config.unlock.feedback = Feedback::None;
        let plain = Plain::with(&config);
        let count = |frame: &[u8]| pixels(frame, width, pitch).filter(|colour| *colour == Rgb(200, 100, 50)).count();
        let none = paint_on(&plain, width, height, &view(0), (Rgb(10, 20, 30), None));
        assert!(pixels(&none, width, pitch).any(|colour| colour == Rgb(10, 20, 30)));
        assert_eq!(count(&none), count(&paint_with(&plain, width, height, &view(5))), "no dots");
    }

    #[test]
    fn the_prompt_goes_below_the_bridge_frames_picture() {
        let (width, height) = (1280, 800);
        let pitch = width as usize * 4 + 64;
        // The firmware's logo in the middle, where the field would be.
        let logo = Picture::new(200, 200, [12, 34, 56, 255].repeat(200 * 200)).unwrap();
        let at = (540, 300);
        let frame = paint_on(&Plain::new(), width, height, &view(3), (BACKGROUND, Some((&logo, at))));
        let colours: Vec<Rgb> = pixels(&frame, width, pitch).collect();
        let logo_pixels = colours.iter().filter(|colour| **colour == Rgb(12, 34, 56)).count();
        assert_eq!(logo_pixels, 200 * 200, "the logo is whole");
        let rows_with_text: Vec<usize> =
            (0..height as usize).filter(|y| colours[y * width as usize..][..width as usize].contains(&TEXT)).collect();
        assert!(rows_with_text.iter().all(|y| *y >= 500), "text from row {}", rows_with_text[0]);
        // On a small screen there is no room below it: the logo goes.
        let frame = paint_on(&Plain::new(), 640, 480, &view(3), (BACKGROUND, Some((&logo, (220, 140)))));
        assert!(pixels(&frame, 640, 640 * 4 + 64).all(|colour| colour != Rgb(12, 34, 56)));
        // Without a prompt, the bridge frame alone.
        let frame = paint_on(&Plain::new(), width, height, &View::default(), (Rgb(1, 2, 3), Some((&logo, at))));
        let colours: Vec<Rgb> = pixels(&frame, width, pitch).collect();
        assert_eq!(colours.iter().filter(|colour| **colour == Rgb(12, 34, 56)).count(), 200 * 200);
        assert_eq!(colours.iter().filter(|colour| **colour == Rgb(1, 2, 3)).count(), 1280 * 800 - 200 * 200);
    }

    #[test]
    fn messages_at_the_bottom() {
        let (width, height) = (1024, 768);
        let pitch = width as usize * 4 + 64;
        let view = View { messages: vec!["Touch the token".to_owned()], ..View::default() };
        let frame = paint(width, height, &view);
        let rows_with_text: Vec<usize> = frame
            .chunks(pitch)
            .enumerate()
            .filter(|(_, row)| row[..width as usize * 4].chunks(4).any(|p| Rgb(p[2], p[1], p[0]) == TEXT))
            .map(|(y, _)| y)
            .collect();
        assert!(!rows_with_text.is_empty() && rows_with_text.iter().all(|y| *y > height as usize * 3 / 4));
    }

    #[test]
    fn small_and_large_screens() {
        for (width, height) in [(320, 200), (3840, 2160), (640, 1600)] {
            paint(width, height, &view(300));
        }
        assert_eq!((scale(1080), scale(1600), scale(2160)), (1.0, 1.5, 2.0));
    }
}
