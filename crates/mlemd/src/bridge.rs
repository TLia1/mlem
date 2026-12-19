//! What was on the screen when `mlemd` started (docs/design/handoff.md, "The
//! bridge frame"): Catnip's handoff variable and the firmware's logo, read
//! once at the start, and the bridge frame decided from them when the
//! first output shows which mode is lit.

use mlem_core::config::Config;
use mlem_core::handoff::{self, Bgrt, Bridge, Facts, PictureRef, Variable, variable};
use mlem_core::picture::Picture;
use mlem_core::plain::Rgb;
use mlem_core::sha256;
use mlem_sys::{Dir, efivar};

use crate::log::{debug, info, warning};
use crate::plain;

/// The firmware's logo is a few hundred kB; this is far more.
const BGRT_LIMIT: usize = 32 << 20;

#[derive(Debug)]
pub struct Handoff {
    variable: Option<Result<Variable, variable::Problem>>,
    bgrt: Option<Bgrt>,
    bgrt_image: Option<BgrtImage>,
    /// The bundle's pictures, each by the SHA-256 of its file.
    bundled: Vec<([u8; 32], Vec<u8>)>,
    believe_catnip: bool,
    firmware_logo: bool,
    colour: Rgb,
    bridge: Option<Bridge>,
    picture: Option<Picture>,
}

impl Handoff {
    /// Reads the variable and the BGRT. Nothing here can stop Mlem: a
    /// source that cannot be read is not there.
    pub fn read(sys: &Dir, bundled: Vec<([u8; 32], Vec<u8>)>, config: &Config) -> Self {
        let variable = sys.dir("firmware/efi/efivars").ok().and_then(|efivars| {
            match efivar::read(&efivars, variable::NAME, variable::GUID) {
                Ok(found) => found.map(|found| Variable::parse(found.attributes, &found.data)),
                Err(e) => {
                    warning!("cannot read Catnip's handoff variable: {e}");
                    None
                }
            }
        });
        let (bgrt, bgrt_image) = match sys.dir("firmware/acpi/bgrt") {
            Ok(dir) => read_bgrt(&dir),
            Err(_) => (None, None),
        };
        Self {
            variable,
            bgrt,
            bgrt_image,
            bundled,
            believe_catnip: config.handoff.catnip,
            firmware_logo: config.handoff.firmware_logo,
            colour: config.plain.background,
            bridge: None,
            picture: None,
        }
    }

    /// The mode Catnip says it left, if it says anything Mlem believes:
    /// what a dark output should be lit with when nothing is lit.
    pub fn catnip_mode(&self) -> Option<(u32, u32)> {
        self.variable.as_ref().and_then(|variable| variable.as_ref().ok()).map(|variable| variable.mode)
    }

    pub fn decided(&self) -> bool {
        self.bridge.is_some()
    }

    /// Decides the bridge frame, once, with the size of the mode that is lit.
    pub fn decide(&mut self, lit: Option<(u32, u32)>) {
        if self.bridge.is_some() {
            return;
        }
        let bundled: Vec<([u8; 32], (u32, u32))> = self
            .bundled
            .iter()
            .filter_map(|(sha, bytes)| Picture::bundled_size(bytes).map(|size| (*sha, size)))
            .collect();
        let facts = Facts {
            variable: self.variable,
            bgrt: self.bgrt,
            bgrt_image: self.bgrt_image.as_ref().map(|(_, sha, size)| (*sha, *size)),
            bundled: &bundled,
            lit,
            believe_catnip: self.believe_catnip,
            firmware_logo: self.firmware_logo,
            colour: self.colour,
        };
        let (mut bridge, doubts) = handoff::decide(&facts);
        for doubt in &doubts {
            info!("bridge frame: {doubt}");
        }
        self.picture = match bridge.picture {
            Some((PictureRef::Bgrt, _)) => {
                self.bgrt_image.as_ref().and_then(|(bytes, _, _)| match Picture::from_bmp(bytes) {
                    Ok(picture) => Some(picture),
                    Err(e) => {
                        warning!("bridge frame: the firmware's logo cannot be decoded: {e}");
                        None
                    }
                })
            }
            Some((PictureRef::Bundle(sha), _)) => {
                self.bundled.iter().find(|(own, _)| *own == sha).and_then(|(_, bytes)| Picture::from_bundle(bytes))
            }
            None => None,
        };
        if bridge.picture.is_some() && self.picture.is_none() {
            bridge.picture = None;
        }
        info!("bridge frame: {}", bridge.describe());
        // Only the picture that is used is kept.
        self.bundled.clear();
        self.bgrt_image = None;
        self.bridge = Some(bridge);
    }

    pub fn bridge(&self) -> Bridge {
        self.bridge.unwrap_or(Bridge::colour(self.colour))
    }

    /// The bridge frame on an output of `size`: its colour, and its picture
    /// with where it goes.
    pub fn on(&self, size: (u32, u32)) -> plain::Bridge<'_> {
        let bridge = self.bridge();
        let picture = bridge.place(size).and_then(|(_, rect)| self.picture.as_ref().map(|p| (p, (rect.x, rect.y))));
        (bridge.colour, picture)
    }
}

/// The BGRT's image as the file has it, with its SHA-256 and its size.
type BgrtImage = (Vec<u8>, [u8; 32], (u32, u32));
/// The BGRT's files: what it says, and its image.
type BgrtFound = (Option<Bgrt>, Option<BgrtImage>);

fn read_bgrt(dir: &Dir) -> BgrtFound {
    let text = |name: &str| dir.read(name, 64).ok().map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    let (Some(status), Some(x), Some(y)) = (text("status"), text("xoffset"), text("yoffset")) else {
        return (None, None);
    };
    let bgrt = Bgrt::parse(&status, &x, &y);
    let image = match dir.read("image", BGRT_LIMIT) {
        Ok(bytes) => match Picture::bmp_size(&bytes) {
            Some(size) => {
                let sha = sha256::digest(&bytes);
                debug!("the firmware's logo: {}x{}, {}", size.0, size.1, sha256::hex(&sha));
                Some((bytes, sha, size))
            }
            None => {
                warning!("the BGRT's image is not a BMP Mlem reads");
                None
            }
        },
        Err(e) => {
            warning!("cannot read the BGRT's image: {e}");
            None
        }
    };
    (bgrt, image)
}
