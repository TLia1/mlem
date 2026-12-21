//! The monitor that exists only here, with the theme on it: drawn by the
//! renderer's own code (`mlem-theme`), over a bridge frame, as at boot.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use mlem_core::config::{Loose, Problem};
use mlem_core::locale::Locale;
use mlem_core::renderer::{OsRelease, Rect, View};
use mlem_theme::{Before, Frame, Monitor, Screen, Source, Theme, Windows, Xrgb};

/// Where the firmware's logo is, as the kernel shows it (root's to read).
const BGRT: &str = "/sys/firmware/acpi/bgrt";

/// What the screen shows before the theme (docs/design/handoff.md, "The
/// bridge frame").
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bridge {
    Colour([u8; 3]),
    /// The firmware's logo, where the firmware put it, on black.
    Firmware,
    /// A picture, such as a Catnip theme's handoff picture, in the middle,
    /// on black.
    Picture(PathBuf),
}

impl Bridge {
    pub fn parse(text: &str) -> Result<Self, String> {
        if text == "firmware" {
            return Ok(Self::Firmware);
        }
        if let Some(hex) = text.strip_prefix('#') {
            let colour = u32::from_str_radix(hex, 16).ok().filter(|_| hex.len() == 6);
            let colour = colour.ok_or_else(|| format!("{text} is not a colour like #1e1e2e"))?;
            let [_, red, green, blue] = colour.to_be_bytes();
            return Ok(Self::Colour([red, green, blue]));
        }
        Ok(Self::Picture(PathBuf::from(text)))
    }

    /// The bridge frame on a monitor of this size: the pixels, the colour,
    /// and where the picture is.
    fn paint(&self, width: u32, height: u32) -> Result<(Frame, [u8; 3], Option<Rect>), String> {
        let (colour, picture) = match self {
            Self::Colour(colour) => return Ok((filled(width, height, *colour), *colour, None)),
            Self::Firmware => {
                let image = fs::read(Path::new(BGRT).join("image"))
                    .map_err(|e| format!("the firmware's logo cannot be read ({e}): it is root's; give a picture"))?;
                let offset = |name: &str| -> Option<u32> {
                    fs::read_to_string(Path::new(BGRT).join(name)).ok()?.trim().parse().ok()
                };
                let picture = image::load_from_memory(&image).map_err(|e| format!("the firmware's logo: {e}"))?;
                ([0, 0, 0], (picture.to_rgba8(), offset("xoffset").zip(offset("yoffset"))))
            }
            Self::Picture(path) => {
                let picture = image::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
                ([0, 0, 0], (picture.to_rgba8(), None))
            }
        };
        let (picture, at) = picture;
        let mut frame = filled(width, height, colour);
        let (wide, high) = picture.dimensions();
        // Where the firmware put it, if it fits; else in the middle.
        let (x, y) = at
            .filter(|(x, y)| x + wide <= width && y + high <= height)
            .unwrap_or((width.saturating_sub(wide) / 2, height.saturating_sub(high) / 2));
        for (px, py, pixel) in picture.enumerate_pixels() {
            let (tx, ty) = (x + px, y + py);
            if tx >= width || ty >= height {
                continue;
            }
            let [red, green, blue, alpha] = pixel.0;
            let over = |under: u8, over: u8| {
                ((u16::from(over) * u16::from(alpha) + u16::from(under) * u16::from(255 - alpha)) / 255) as u8
            };
            frame.pixels[(ty * width + tx) as usize] =
                Xrgb::new(over(colour[0], red), over(colour[1], green), over(colour[2], blue));
        }
        let rect = Rect { x, y, width: wide.min(width - x.min(width)), height: high.min(height - y.min(height)) };
        Ok((frame, colour, Some(rect)))
    }
}

fn filled(width: u32, height: u32, [red, green, blue]: [u8; 3]) -> Frame {
    let mut frame = Frame::new(width, height);
    frame.pixels.fill(Xrgb::new(red, green, blue));
    frame
}

/// The theme on the monitor.
pub struct Stage {
    windows: Windows,
    /// As the command line names it.
    theme: String,
    language: Locale,
    options: BTreeMap<String, Loose>,
    bridge: Bridge,
    pub monitor: Monitor,
    /// The theme's folder, and those of the themes it extends.
    folders: Vec<PathBuf>,
    loaded: Option<(Theme, Screen)>,
    /// What the monitor shows, as the renderer's memory would hold it.
    pixels: Vec<Xrgb>,
    told: Option<View>,
}

impl Stage {
    pub fn new(
        windows: Windows,
        theme: String,
        language: Locale,
        options: BTreeMap<String, Loose>,
        bridge: Bridge,
        monitor: Monitor,
    ) -> Self {
        Self {
            windows,
            theme,
            language,
            options,
            bridge,
            monitor,
            folders: Vec::new(),
            loaded: None,
            pixels: Vec::new(),
            told: None,
        }
    }

    /// Loads the theme and shows it over the bridge frame, or the default
    /// one if it is broken, as the renderer would. Returns what is wrong
    /// with it. Its entry waits for [`Self::enter`].
    pub fn load(&mut self) -> Result<Vec<Problem>, String> {
        let source = Source::named_on_command_line(&self.theme)?.speaking(&self.language);
        // A change to a theme it extends, or to a translation, shows too.
        self.folders = source.own_folders();
        let (theme, mut problems) = match Theme::load(source, &self.options, OsRelease::default()) {
            Ok(theme) => (theme, Vec::new()),
            Err(problems) => {
                let built_in = Source::built_in().speaking(&self.language);
                let theme = Theme::load(built_in, &BTreeMap::new(), OsRelease::default())
                    .map_err(|problems| format!("{problems:?}"))?;
                (theme, problems)
            }
        };
        let Monitor { width, height, .. } = self.monitor;
        let (frame, colour, picture) = self.bridge.paint(width, height)?;
        self.pixels.clone_from(&frame.pixels);
        let screen =
            theme.show(&self.windows, self.monitor, Before { colour, frame, picture }).map_err(|e| e.to_string())?;
        if problems.is_empty() {
            problems = theme.problems();
        }
        self.loaded = Some((theme, screen));
        self.told = None;
        Ok(problems)
    }

    pub fn enter(&mut self) {
        if let Some((_, screen)) = &mut self.loaded {
            screen.enter();
        }
    }

    /// Draws what changed. Returns whether anything did.
    pub fn draw(&mut self, view: &View, now: Duration) -> bool {
        let Some((_, screen)) = &mut self.loaded else { return false };
        if self.told.as_ref() != Some(view) {
            screen.update(view, now);
            self.told = Some(view.clone());
        }
        screen.tick(now);
        screen.draw(&mut self.pixels, self.monitor.width as usize).is_some()
    }

    pub fn is_moving(&self) -> bool {
        self.loaded.as_ref().is_some_and(|(_, screen)| screen.is_moving())
    }

    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 3]> {
        if x >= self.monitor.width || y >= self.monitor.height {
            return None;
        }
        self.pixels.get((y * self.monitor.width + x) as usize).map(|pixel| pixel.rgb())
    }

    /// What is on the monitor, as a PNG file.
    pub fn save(&self, file: &Path) -> Result<(), String> {
        let Monitor { width, height, .. } = self.monitor;
        let bytes: Vec<u8> = self.pixels.iter().flat_map(|pixel| pixel.rgb()).collect();
        let picture = image::RgbImage::from_raw(width, height, bytes).ok_or("the picture has the wrong size")?;
        picture.save(file).map_err(|e| format!("{}: {e}", file.display()))
    }

    /// When each of the theme's files last changed, to see that one has.
    pub fn stamps(&self) -> BTreeMap<PathBuf, SystemTime> {
        let mut stamps = BTreeMap::new();
        let mut folders: Vec<PathBuf> = self.folders.clone();
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() => folders.push(entry.path()),
                    Ok(_) => {
                        if let Ok(changed) = entry.metadata().and_then(|meta| meta.modified()) {
                            stamps.insert(entry.path(), changed);
                        }
                    }
                    Err(_) => {}
                }
            }
        }
        stamps
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridges_are_read() {
        assert_eq!(Bridge::parse("#1e1e2e"), Ok(Bridge::Colour([0x1e, 0x1e, 0x2e])));
        assert_eq!(Bridge::parse("firmware"), Ok(Bridge::Firmware));
        assert!(Bridge::parse("#12345").is_err());
        assert_eq!(Bridge::parse("logo.png"), Ok(Bridge::Picture("logo.png".into())));
    }
}
