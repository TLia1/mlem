//! What the scenarios of M3 look for in a boot (docs/development/testing.md,
//! "Seeing a gap"): Catnip's handoff frame as the camera saw it, the bridge
//! frame `mlemd` drew on the real driver, the moments between, what the
//! monitor saw of each CRTC, and the outputs `mlemd` lit. The pictures
//! expected are drawn here with `mlem-core`, from what Catnip's serial
//! event and the BGRT say.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use mlem_core::handoff;
use mlem_core::picture::Picture as Image;
use mlem_core::plain::Rgb;
use mlem_vm_camera::{Film, Frame, Picture};

/// Long enough for the camera to have looked twice: what was drawn before a
/// line came is on the film by then.
pub const SETTLED: Duration = Duration::from_millis(45);

/// Catnip's `handoff` event on the serial port: what it drew, and when the
/// line came.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatnipFrame {
    pub at: Duration,
    pub mode: (u32, u32),
    pub colour: Rgb,
    /// `firmware` or `theme`, and where.
    pub picture: Option<(String, handoff::Rect)>,
}

impl CatnipFrame {
    /// `CATNIP:EVENT handoff mode=1280x800 color=#1e1e2e picture=theme rect=560,320,160,160`.
    pub fn parse(line: &str, at: Duration) -> Option<Self> {
        let rest = line.split("CATNIP:EVENT handoff ").nth(1)?;
        let mut fields = BTreeMap::new();
        for word in rest.split_whitespace() {
            let (key, value) = word.split_once('=')?;
            fields.insert(key, value);
        }
        let mode = size(fields.get("mode")?)?;
        let colour = u32::from_str_radix(fields.get("color")?.strip_prefix('#')?, 16).ok()?;
        let colour = Rgb((colour >> 16) as u8, (colour >> 8) as u8, colour as u8);
        let picture = match *fields.get("picture")? {
            "none" => None,
            source => {
                let numbers: Vec<u32> =
                    fields.get("rect")?.split(',').map(str::parse).collect::<Result<_, _>>().ok()?;
                let &[x, y, width, height] = numbers.as_slice() else { return None };
                Some((source.to_owned(), handoff::Rect { x, y, width, height }))
            }
        };
        Some(Self { at, mode, colour, picture })
    }

    /// The first in the serial port's lines.
    pub fn find(serial: &[(Duration, String)]) -> Option<Self> {
        serial.iter().find_map(|(at, line)| Self::parse(line, *at))
    }
}

/// `WxH`.
pub fn size(text: &str) -> Option<(u32, u32)> {
    let (width, height) = text.split_once('x')?;
    Some((width.parse().ok()?, height.parse().ok()?))
}

/// The pictures the bridge frame can show: the test theme's, and the
/// firmware's logo as the VM's BGRT has it.
#[derive(Default)]
pub struct Pictures {
    pub theme: Vec<Image>,
    pub bgrt: Option<(Image, (u32, u32))>,
}

impl Pictures {
    /// The theme's pictures, from the run's ESP.
    pub fn theme(esp: &Path) -> Result<Vec<Image>> {
        let folder = esp.join("EFI/catnip/themes/mlem-vm");
        ["logo.png", "logo@2x.png"]
            .iter()
            .map(|name| {
                let path = folder.join(name);
                let image = image::open(&path).with_context(|| format!("reading {}", path.display()))?.to_rgba8();
                let (width, height) = image.dimensions();
                Image::new(width, height, image.into_raw()).context("a picture too large")
            })
            .collect()
    }

    /// The BGRT's logo and its offsets, from the files the agent read.
    pub fn bgrt(image: &[u8], xoffset: &str, yoffset: &str) -> Result<(Image, (u32, u32))> {
        let logo = Image::from_bmp(image).map_err(|e| anyhow::anyhow!("the BGRT's image: {e}"))?;
        Ok((logo, (xoffset.trim().parse()?, yoffset.trim().parse()?)))
    }
}

/// A frame of `size`: `colour`, and `picture` at `at` if there is one.
pub fn frame(colour: Rgb, picture: Option<(&Image, (u32, u32))>, size: (u32, u32)) -> Picture {
    Picture { width: size.0, height: size.1, rgb: handoff::rgb(colour, picture, size.0, size.1) }
}

/// Whether `picture` shows the opaque `logo` at `at`, pixel for pixel.
pub fn shows(picture: &Picture, logo: &Image, at: (u32, u32)) -> bool {
    if at.0 + logo.width > picture.width || at.1 + logo.height > picture.height {
        return false;
    }
    (0..logo.height).all(|y| {
        (0..logo.width).all(|x| {
            let [r, g, b, _] = logo.at(x, y);
            picture.pixel(at.0 + x, at.1 + y) == [r, g, b]
        })
    })
}

/// The frame Catnip's event describes, drawn by Mlem's code.
pub fn catnip_frame(event: &CatnipFrame, pictures: &Pictures) -> Result<Picture> {
    let picture = match &event.picture {
        None => None,
        Some((source, rect)) => {
            let image = match source.as_str() {
                "firmware" => {
                    &pictures.bgrt.as_ref().context("Catnip drew the firmware's logo, and there is no BGRT")?.0
                }
                _ => pictures
                    .theme
                    .iter()
                    .find(|image| (image.width, image.height) == rect.size())
                    .with_context(|| format!("no picture of the theme is {}x{}", rect.width, rect.height))?,
            };
            Some((image, (rect.x, rect.y)))
        }
    };
    Ok(frame(event.colour, picture, event.mode))
}

/// From the agent's `clock` line: how the VM's monotonic clock, which the
/// journal and the monitor use, maps to the camera's.
#[derive(Debug, Clone, Copy)]
pub struct Clock {
    /// The camera's time when the VM's clock read 0.
    zero: f64,
}

impl Clock {
    pub fn from_agent(lines: &[(Duration, String)]) -> Option<Self> {
        lines.iter().find_map(|(at, line)| {
            let seconds: f64 = line.strip_prefix("clock ")?.parse().ok()?;
            Some(Self { zero: at.as_secs_f64() - seconds })
        })
    }

    /// The camera's time of a moment of the VM's clock.
    pub fn camera(self, vm: f64) -> Duration {
        Duration::from_secs_f64((self.zero + vm).max(0.0))
    }

    /// The VM's time of a moment of the camera's clock.
    pub fn vm(self, camera: Duration) -> f64 {
        camera.as_secs_f64() - self.zero
    }
}

/// An output `mlemd` found, as its journal says.
#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    pub name: String,
    pub size: (u32, u32),
    pub lit: bool,
    pub simple: bool,
    pub card: String,
    /// When its first frame was committed, on the VM's clock, and whether
    /// it was a mode-set.
    pub first_frame: Option<(f64, bool)>,
    /// When it first showed a frame of the theme, on the VM's clock.
    pub theme: Option<f64>,
}

/// What `mlemd`'s journal says of outputs and of the bridge frame.
#[derive(Debug, Default)]
pub struct MlemLog {
    pub outputs: BTreeMap<u32, Output>,
    pub bridge: Vec<String>,
}

impl MlemLog {
    /// From `journalctl --output=short-monotonic` lines.
    pub fn parse(log: &str) -> Self {
        let mut out = Self::default();
        for line in log.lines() {
            let Some(at) = line.strip_prefix('[').and_then(|rest| rest.split(']').next()?.trim().parse::<f64>().ok())
            else {
                continue;
            };
            let Some((_, said)) = line.split_once("]: ") else { continue };
            if let Some(bridge) = said.strip_prefix("bridge frame: ") {
                out.bridge.push(bridge.to_owned());
                continue;
            }
            let Some((id, rest)) = said.strip_prefix("output ").and_then(|rest| rest.split_once(": ")) else {
                continue;
            };
            let Ok(id) = id.parse::<u32>() else { continue };
            if let Some(rest) = rest.strip_prefix("first frame, ") {
                if let Some(output) = out.outputs.get_mut(&id) {
                    output.first_frame = Some((at, rest.contains("with a mode-set")));
                }
                continue;
            }
            if rest == "the theme" {
                if let Some(output) = out.outputs.get_mut(&id) {
                    output.theme.get_or_insert(at);
                }
                continue;
            }
            // `Virtual-1 1920x1080@75, dark on dri/card1`
            let Some((head, card)) = rest.rsplit_once(" on ") else { continue };
            let mut words = head.split(", ");
            let Some((name, mode)) = words.next().and_then(|first| first.split_once(' ')) else { continue };
            let Some(size) = mode.split('@').next().and_then(size) else { continue };
            let flags: Vec<&str> = words.collect();
            out.outputs.insert(
                id,
                Output {
                    name: name.to_owned(),
                    size,
                    lit: flags.contains(&"lit"),
                    simple: flags.contains(&"simpledrm"),
                    card: card.to_owned(),
                    first_frame: None,
                    theme: None,
                },
            );
        }
        out
    }

    /// The first output of the real driver, which the firmware left dark.
    pub fn real(&self) -> Option<(u32, &Output)> {
        self.outputs.iter().find(|(_, output)| !output.simple).map(|(id, output)| (*id, output))
    }

    /// When the theme was first on screen, on any output: the bridge frame
    /// is only there until then.
    pub fn theme(&self) -> Option<f64> {
        self.outputs.values().filter_map(|output| output.theme).reduce(f64::min)
    }

    /// Rule 1 of docs/design/handoff.md: no lit output of a real driver got
    /// a mode-set.
    pub fn check_no_mode_set(&self) -> Result<()> {
        for (id, output) in &self.outputs {
            if output.lit && !output.simple && output.first_frame.is_some_and(|(_, mode_set)| mode_set) {
                bail!("output {id} ({}) was lit, and mlemd's first frame there was a mode-set", output.name);
            }
        }
        Ok(())
    }
}

/// Fails unless every picture on the film from `from` until `until` is one
/// of `allowed`, in their order: each may last, or give way to a later one,
/// never to an earlier one. Returns how many frames there were.
pub fn check_sequence(film: &Film, from: Duration, until: Duration, allowed: &[(&str, &Picture)]) -> Result<usize> {
    let mut current = 0;
    let frames: Vec<&Frame> = film.between(from, until).iter().filter(|frame| frame.at < until).collect();
    for frame in &frames {
        let picture = film.picture(frame);
        match allowed.iter().skip(current).position(|(_, wanted)| **wanted == **picture) {
            Some(index) => current += index,
            None => {
                let (name, wanted) = allowed[current];
                let how = wanted.compare(picture).map_or_else(String::new, |difference| {
                    format!(
                        ": {} pixels differ{}",
                        difference.pixels,
                        difference.first.map_or_else(String::new, |((x, y), a, b)| format!(
                            ", the first at {x},{y}: {a:?} expected, {b:?} seen"
                        ))
                    )
                });
                bail!("at {:.0} ms the screen was not {name}{how} ({})", ms(frame.at), picture.describe());
            }
        }
    }
    Ok(frames.len())
}

/// A picture that shows a gap where `bridge` was expected: much of what
/// was lit in `bridge` is black.
pub fn is_gap(picture: &Picture, bridge: &Picture) -> bool {
    if (picture.width, picture.height) != (bridge.width, bridge.height) {
        return picture.rgb.as_chunks::<3>().0.iter().all(|pixel| *pixel == [0, 0, 0]);
    }
    let (mut lit, mut gone) = (0usize, 0usize);
    for (seen, wanted) in picture.rgb.as_chunks::<3>().0.iter().zip(bridge.rgb.as_chunks::<3>().0) {
        if *wanted != [0, 0, 0] {
            lit += 1;
            if *seen == [0, 0, 0] {
                gone += 1;
            }
        }
    }
    lit > 0 && gone * 2 > lit
}

/// The first picture from `from` on that differs from `bridge` in more than
/// a fifth of its pixels, or has another size: the display manager's.
pub fn greeter(film: &Film, from: Duration, bridge: &Picture) -> Option<(Duration, Arc<Picture>)> {
    film.frames().iter().filter(|frame| frame.at >= from).find_map(|frame| {
        let picture = film.picture(frame);
        let differs = bridge
            .compare(picture)
            .is_some_and(|difference| difference.sizes.is_some() || difference.pixels > picture.rgb.len() / 3 / 5);
        differs.then(|| (frame.at, picture.clone()))
    })
}

/// What the monitor saw (docs/development/testing.md, "Seeing a gap"):
/// fails at a CRTC that showed a framebuffer and then showed none, or went
/// off, while its card was there, before `until` on the VM's clock.
/// Returns a note on what it saw.
pub fn check_monitor(log: &str, until: f64) -> Result<String> {
    let mut lit: BTreeMap<String, bool> = BTreeMap::new();
    let mut changes = 0;
    let mut blinks: Vec<f64> = Vec::new();
    let mut watching = false;
    for line in log.lines() {
        let Some((at, said)) = line.trim_start().split_once(' ') else { continue };
        let Ok(at) = at.parse::<f64>() else { continue };
        if said == "watching" {
            watching = true;
        }
        if at > until {
            break;
        }
        if let Some(rest) = said.strip_prefix("nobody looked for ") {
            if let Some(ms) = rest.strip_suffix(" ms").and_then(|ms| ms.parse::<f64>().ok()) {
                blinks.push(ms);
            }
            continue;
        }
        // `card1 virtio_gpu CRTC 0: 1280x800, framebuffer 44 by mlemd`, or `card0 simpledrm: gone`.
        if let Some(card) = said.strip_suffix(": gone") {
            let card = card.split(' ').next().unwrap_or_default().to_owned();
            lit.retain(|key, _| !key.starts_with(&format!("{card} ")));
            continue;
        }
        let Some((key, shown)) = said.split_once(": ") else { continue };
        if !key.contains(" CRTC ") {
            continue;
        }
        changes += 1;
        let now = shown.contains(", framebuffer ");
        if lit.get(key) == Some(&true) && !now {
            bail!("the monitor: at {at:.4} s, {key}, which showed a framebuffer, shows {shown}");
        }
        lit.insert(key.to_owned(), now);
    }
    if !watching {
        bail!("the monitor did not start");
    }
    let mut note = format!("The monitor saw {changes} changes of the CRTCs, none of them dark after lit");
    if let Some(longest) = blinks.iter().copied().reduce(f64::max) {
        let _ = write!(note, "; it could not look for up to {longest:.1} ms, {} times", blinks.len());
    }
    note.push('.');
    Ok(note)
}

pub fn ms(at: Duration) -> f64 {
    at.as_secs_f64() * 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catnips_event() {
        let line = "CATNIP:EVENT handoff mode=1280x800 color=#1e1e2e picture=theme rect=560,320,160,160";
        let event = CatnipFrame::parse(line, Duration::from_secs(1)).unwrap();
        assert_eq!(event.mode, (1280, 800));
        assert_eq!(event.colour, Rgb(0x1e, 0x1e, 0x2e));
        assert_eq!(
            event.picture,
            Some(("theme".to_owned(), handoff::Rect { x: 560, y: 320, width: 160, height: 160 }))
        );
        let none =
            CatnipFrame::parse("x CATNIP:EVENT handoff mode=1024x768 color=#000000 picture=none", Duration::ZERO);
        assert_eq!(none.unwrap().picture, None);
    }

    #[test]
    fn mlemds_journal() {
        let log = "\
[    0.777410] archlinux mlemd[97]: output 0: Unknown-1 1280x800@60, lit, simpledrm on dri/card0
[    0.800000] archlinux mlemd[97]: bridge frame: Catnip's: #1e1e2e, in 1280x800
[    0.830112] archlinux mlemd[97]: output 1: Virtual-1 1280x800@75, dark on dri/card1
[    0.894170] archlinux mlemd[97]: output 1: first frame, framebuffer 44, with a mode-set
[    0.910000] archlinux mlemd[97]: output 1: the theme
[    1.500000] archlinux mlemd[97]: output 1: the theme
";
        let parsed = MlemLog::parse(log);
        assert_eq!(parsed.outputs.len(), 2);
        let (id, real) = parsed.real().unwrap();
        assert_eq!((id, real.size, real.lit, real.first_frame), (1, (1280, 800), false, Some((0.894170, true))));
        assert!(parsed.outputs[&0].simple && parsed.outputs[&0].lit);
        assert_eq!(parsed.bridge, ["Catnip's: #1e1e2e, in 1280x800"]);
        assert_eq!(parsed.theme(), Some(0.91));
        parsed.check_no_mode_set().unwrap();
    }

    #[test]
    fn the_monitor() {
        let fine = "\
     0.100000 watching
     0.200000 card0 simpledrm CRTC 0: off, no framebuffer
     0.300000 card0 simpledrm CRTC 0: 1280x800, framebuffer 40 by mlemd
     0.400000 card0 simpledrm: gone
     0.500000 card1 virtio_gpu CRTC 0: off, no framebuffer
     0.600000 card1 virtio_gpu CRTC 0: 1280x800, framebuffer 44 by mlemd
     0.700000 nobody looked for 12.5 ms
";
        assert!(check_monitor(fine, 10.0).unwrap().contains("12.5 ms, 1 times"));
        let dark = format!("{fine}     0.800000 card1 virtio_gpu CRTC 0: 1280x800, no framebuffer\n");
        assert!(check_monitor(&dark, 10.0).is_err());
        assert!(check_monitor(&dark, 0.75).is_ok());
    }

    #[test]
    fn a_gap_is_black_where_the_bridge_is_lit() {
        let bridge = Picture::solid(4, 4, [30, 30, 46]);
        assert!(is_gap(&Picture::solid(4, 4, [0, 0, 0]), &bridge));
        assert!(!is_gap(&bridge, &bridge));
        assert!(is_gap(&Picture::solid(8, 8, [0, 0, 0]), &bridge));
    }
}
