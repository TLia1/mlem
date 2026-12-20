//! `cargo xtask golden [--update]` (docs/development/testing.md, "Golden
//! images"): the bridge frames from each source, drawn by `mlem-core`,
//! against the pictures in `tests/golden/bridge`; and Catnip's handoff
//! frames, drawn by Catnip's own code in `catnip-preview`, against Mlem's
//! drawing of the same frame from what Catnip's variable says, pixel for
//! pixel (docs/design/handoff.md, "The bridge frame").
//!
//! The pictures are the test VM's: its Catnip theme's handoff picture,
//! with soft edges, and a firmware logo in `tests/golden/bridge`.
//!
//! Then the bundled themes, drawn by `mlem-preview --screenshot` with the
//! renderer's own code, against `tests/golden/themes`: every moment of the
//! made-up boot at the VM's size, and the boot and the prompt at two more.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;

use anyhow::{Context, Result, bail};
use mlem_core::handoff::{self, Bgrt, Bridge, Facts, PictureRef, PictureSource, Placed, Rect, Source, Variable};
use mlem_core::picture::Picture;
use mlem_core::plain::Rgb;
use mlem_core::sha256;

use crate::{root, target_dir};

/// The VM's screen, as OVMF leaves it.
const SCREEN: (u32, u32) = (1280, 800);
/// Where the test firmware put its logo.
const BGRT_AT: (u32, u32) = (543, 371);
/// The test theme's background.
const THEME_COLOUR: Rgb = Rgb(0x1e, 0x1e, 0x2e);
/// `BOOTSERVICE_ACCESS | RUNTIME_ACCESS`, as Catnip sets them.
const VOLATILE: u32 = 6;

/// What the bridge frame can be drawn from: the test pictures.
struct Pictures {
    /// The theme's picture files, `logo.png` and `logo@2x.png`.
    theme: Vec<Vec<u8>>,
    /// The firmware's logo, a BMP.
    firmware: Vec<u8>,
}

impl Pictures {
    fn read() -> Result<Self> {
        let folder = root().join("tests/vm/esp/EFI/catnip/themes/mlem-vm");
        let read = |path: PathBuf| fs::read(&path).with_context(|| format!("reading {}", path.display()));
        Ok(Self {
            theme: vec![read(folder.join("logo.png"))?, read(folder.join("logo@2x.png"))?],
            firmware: read(root().join("tests/golden/bridge/firmware-logo.bmp"))?,
        })
    }

    /// The bundle's pictures, as `mlem bundle` decodes them.
    fn bundled(&self) -> Result<Vec<([u8; 32], Picture)>> {
        self.theme
            .iter()
            .map(|file| {
                let image = image::load_from_memory_with_format(file, image::ImageFormat::Png)?.to_rgba8();
                let (width, height) = image.dimensions();
                let picture = Picture::new(width, height, image.into_raw()).context("a picture too large")?;
                Ok((sha256::digest(file), picture))
            })
            .collect()
    }

    fn bgrt(&self) -> Result<(Bgrt, [u8; 32], Picture)> {
        let picture = Picture::from_bmp(&self.firmware).map_err(|e| anyhow::anyhow!("the test BMP: {e}"))?;
        let table = Bgrt { displayed: true, turned: false, x: BGRT_AT.0, y: BGRT_AT.1 };
        Ok((table, sha256::digest(&self.firmware), picture))
    }
}

/// Mlem's bridge frame on an output of `size`, as RGB, from these facts.
fn mlem_frame(facts: &Facts<'_>, pictures: &Pictures, size: (u32, u32)) -> Result<(Bridge, Vec<u8>)> {
    let (bridge, _) = handoff::decide(facts);
    let bundled = pictures.bundled()?;
    let (_, _, logo) = pictures.bgrt()?;
    let picture = match bridge.place(size) {
        Some((PictureRef::Bgrt, rect)) => Some((&logo, (rect.x, rect.y))),
        Some((PictureRef::Bundle(sha), rect)) => {
            bundled.iter().find(|(own, _)| *own == sha).map(|(_, picture)| (picture, (rect.x, rect.y)))
        }
        None => None,
    };
    Ok((bridge, handoff::rgb(bridge.colour, picture, size.0, size.1)))
}

/// The facts of a boot, with these sources.
fn facts<'a>(
    variable: Option<Variable>,
    bgrt: Option<(Bgrt, [u8; 32], (u32, u32))>,
    bundled: &'a [([u8; 32], (u32, u32))],
    lit: (u32, u32),
) -> Facts<'a> {
    Facts {
        variable: variable.map(|variable| Variable::parse(VOLATILE, &variable.to_bytes())),
        bgrt: bgrt.map(|(table, _, _)| table),
        bgrt_image: bgrt.map(|(_, sha, size)| (sha, size)),
        bundled,
        lit: Some(lit),
        believe_catnip: true,
        firmware_logo: true,
        colour: Rgb(0x10, 0x20, 0x30),
    }
}

pub fn run(update: bool) -> Result<()> {
    let pictures = Pictures::read()?;
    let bundled: Vec<([u8; 32], (u32, u32))> =
        pictures.bundled()?.iter().map(|(sha, picture)| (*sha, (picture.width, picture.height))).collect();
    let (table, bmp_sha, logo) = pictures.bgrt()?;
    let bgrt = Some((table, bmp_sha, (logo.width, logo.height)));
    let theme_logo = bundled[0];
    let centred = Rect::centred(theme_logo.1, SCREEN).context("the logo fits")?;
    let at_offsets = Rect { x: BGRT_AT.0, y: BGRT_AT.1, width: logo.width, height: logo.height };
    let catnip = |picture: Option<(PictureSource, Rect, [u8; 32])>, mode| Variable {
        drew: true,
        mode,
        colour: if picture.is_some_and(|(source, _, _)| source == PictureSource::FirmwareLogo) {
            Rgb(0, 0, 0)
        } else {
            THEME_COLOUR
        },
        picture: picture.map(|(source, rect, sha256)| Placed { source, rect, sha256 }),
    };
    let theme_picture = Some((PictureSource::Theme, centred, theme_logo.0));
    let firmware_picture = Some((PictureSource::FirmwareLogo, at_offsets, bmp_sha));

    // name, facts, the output's size, the source it must come from
    let cases: Vec<(&str, Facts<'_>, (u32, u32), Source)> = vec![
        ("catnip-image", facts(Some(catnip(theme_picture, SCREEN)), bgrt, &bundled, SCREEN), SCREEN, Source::Catnip),
        (
            "catnip-firmware",
            facts(Some(catnip(firmware_picture, SCREEN)), bgrt, &bundled, SCREEN),
            SCREEN,
            Source::Catnip,
        ),
        ("catnip-color", facts(Some(catnip(None, SCREEN)), bgrt, &bundled, SCREEN), SCREEN, Source::Catnip),
        ("firmware", facts(None, bgrt, &bundled, SCREEN), SCREEN, Source::Firmware),
        ("theme", facts(None, None, &bundled, SCREEN), SCREEN, Source::Theme),
        // Catnip's mode is not the one lit: the firmware's logo.
        ("mismatch", facts(Some(catnip(theme_picture, (1024, 768))), bgrt, &bundled, SCREEN), SCREEN, Source::Firmware),
        // Catnip's frame on the real driver's output, lit at another size.
        (
            "catnip-image-1920x1080",
            facts(Some(catnip(theme_picture, SCREEN)), bgrt, &bundled, SCREEN),
            (1920, 1080),
            Source::Catnip,
        ),
        // A picture that is not in the bundle: the colour alone.
        ("catnip-unbundled", facts(Some(catnip(theme_picture, SCREEN)), bgrt, &[], SCREEN), SCREEN, Source::Catnip),
    ];
    let folder = root().join("tests/golden/bridge");
    let mut failed = Vec::new();
    for (name, facts, size, source) in &cases {
        let (bridge, rgb) = mlem_frame(facts, &pictures, *size)?;
        if bridge.source != *source {
            failed.push(format!("{name}: the bridge frame is {:?}'s, not {source:?}'s", bridge.source));
        }
        let path = folder.join(format!("{name}.png"));
        if update {
            save(&path, *size, &rgb)?;
            eprintln!("xtask: golden: wrote {}", path.display());
            continue;
        }
        match load(&path) {
            Ok((stored_size, stored)) if stored_size == *size && stored == rgb => {
                eprintln!("xtask: golden: {name}: the same");
            }
            Ok(_) | Err(_) => {
                let actual = target_dir().join("golden").join(format!("{name}.actual.png"));
                fs::create_dir_all(actual.parent().context("a folder")?)?;
                save(&actual, *size, &rgb)?;
                failed.push(format!("{name}: not as {} (drawn now: {})", path.display(), actual.display()));
            }
        }
    }
    failed.extend(against_catnip(&pictures)?);
    failed.extend(themes(update)?);
    if !failed.is_empty() {
        bail!("golden images:\n  {}", failed.join("\n  "));
    }
    eprintln!("xtask: golden: all the same");
    Ok(())
}

/// Each `display.handoff` drawn by `catnip-preview`, and by Mlem from the
/// variable `catnip-preview` wrote.
fn against_catnip(pictures: &Pictures) -> Result<Vec<String>> {
    let Some(catnip) = crate::vm::catnip_dir() else {
        eprintln!("xtask: golden: no checkout of Catnip in ../catnip or MLEM_CATNIP: its frames are not compared");
        return Ok(Vec::new());
    };
    let out = target_dir().join("golden/catnip");
    fs::create_dir_all(&out)?;
    let config = out.join("catnip.toml");
    fs::write(&config, "[display]\ntheme = \"mlem-vm\"\n")?;
    let bmp = root().join("tests/golden/bridge/firmware-logo.bmp");
    let at = format!("{},{}", BGRT_AT.0, BGRT_AT.1);
    let bundled: Vec<([u8; 32], (u32, u32))> =
        pictures.bundled()?.iter().map(|(sha, picture)| (*sha, (picture.width, picture.height))).collect();
    let (table, bmp_sha, logo) = pictures.bgrt()?;
    // name, catnip-preview's arguments, whether the BGRT is there
    let cases: [(&str, Vec<String>, bool); 6] = [
        ("image", args(&["--handoff", "image"]), false),
        ("image-scale-2", args(&["--handoff", "image", "--scale", "2"]), false),
        ("color", args(&["--handoff", "color"]), false),
        ("firmware", args(&["--handoff", "firmware", "--bgrt", &bmp.to_string_lossy(), "--bgrt-at", &at]), true),
        (
            "firmware-mode-changed",
            args(&[
                "--handoff",
                "firmware",
                "--bgrt",
                &bmp.to_string_lossy(),
                "--bgrt-at",
                &at,
                "--firmware-size",
                "1024x768",
            ]),
            true,
        ),
        ("black", args(&["--handoff", "black"]), false),
    ];
    let mut failed = Vec::new();
    for (name, mut arguments, with_bgrt) in cases {
        let (png, var) = (out.join(format!("{name}.png")), out.join(format!("{name}.var")));
        arguments.extend(args(&["--esp", &root().join("tests/vm/esp").to_string_lossy()]));
        arguments.extend(args(&["--config", &config.to_string_lossy(), "--size", "1280x800"]));
        arguments.extend(args(&["--screenshot", &png.to_string_lossy(), "--variable", &var.to_string_lossy()]));
        preview(&catnip, &arguments)?;
        let variable = Variable::parse(VOLATILE, &fs::read(&var)?);
        let facts = Facts {
            variable: Some(variable),
            bgrt: with_bgrt.then_some(table),
            bgrt_image: with_bgrt.then_some((bmp_sha, (logo.width, logo.height))),
            bundled: &bundled,
            lit: Some(SCREEN),
            believe_catnip: true,
            firmware_logo: true,
            colour: Rgb(0x10, 0x20, 0x30),
        };
        let (bridge, rgb) = mlem_frame(&facts, pictures, SCREEN)?;
        let (size, theirs) = load(&png)?;
        if bridge.source != Source::Catnip {
            failed.push(format!("catnip {name}: Mlem did not take Catnip's variable: {variable:?}"));
        }
        let differ = theirs.chunks(3).zip(rgb.chunks(3)).filter(|(a, b)| a != b).count();
        if size != SCREEN || differ > 0 {
            let actual = out.join(format!("{name}.mlem.png"));
            save(&actual, SCREEN, &rgb)?;
            failed.push(format!("catnip {name}: {differ} pixels differ ({} and {})", png.display(), actual.display()));
        } else {
            eprintln!("xtask: golden: Catnip's {name} frame and Mlem's: the same, {}", bridge.describe());
        }
    }
    Ok(failed)
}

/// The themes in `themes/`.
const THEMES: [&str; 3] = ["default", "minimal", "rise"];
/// `mlem-preview --moment`.
const MOMENTS: [&str; 8] = ["boot", "prompt", "wrong", "checking", "messages", "update", "shutdown", "reboot"];
/// Two more sizes, for the moments that are laid out the most.
const OTHER_SIZES: [((u32, u32), [&str; 2]); 2] =
    [((1920, 1080), ["boot", "prompt"]), ((3840, 2160), ["boot", "prompt"])];

fn themes(update: bool) -> Result<Vec<String>> {
    crate::run(&mut crate::cargo_command(&["build", "--quiet", "--package", "mlem-preview"]))?;
    let preview = target_dir().join("debug/mlem-preview");
    let folder = root().join("tests/golden/themes");
    let drawn = target_dir().join("golden/themes");
    fs::create_dir_all(&folder)?;
    fs::create_dir_all(&drawn)?;
    let mut cases = Vec::new();
    for theme in THEMES {
        cases.extend(MOMENTS.iter().map(|moment| (theme, SCREEN, *moment)));
        for (size, moments) in OTHER_SIZES {
            cases.extend(moments.iter().map(|moment| (theme, size, *moment)));
        }
    }
    // One preview a core: a picture of 3840x2160 takes seconds unoptimised.
    let cores = thread::available_parallelism().map_or(4, usize::from);
    let mut results = Vec::new();
    for chunk in cases.chunks(cores) {
        let shots: Vec<_> = chunk
            .iter()
            .map(|&(theme, (width, height), moment)| {
                let name = format!("{theme}-{width}x{height}-{moment}");
                let file = drawn.join(format!("{name}.png"));
                let mut cmd = Command::new(&preview);
                cmd.arg(root().join("themes").join(theme));
                cmd.args(["--size", &format!("{width}x{height}"), "--moment", moment, "--screenshot"]).arg(&file);
                (name, file, thread::spawn(move || cmd.output()))
            })
            .collect();
        for (name, file, shot) in shots {
            let output = shot.join().map_err(|_| anyhow::anyhow!("a thread ended badly"))??;
            results.push((name, file, output));
        }
    }
    let mut failed = Vec::new();
    for (name, file, output) in results {
        if !output.status.success() {
            let said = String::from_utf8_lossy(&output.stderr);
            failed.push(format!("{name}: mlem-preview failed: {}", said.trim()));
            continue;
        }
        let path = folder.join(format!("{name}.png"));
        if update {
            fs::copy(&file, &path).with_context(|| format!("writing {}", path.display()))?;
            eprintln!("xtask: golden: wrote {}", path.display());
            continue;
        }
        match (load(&path), load(&file)) {
            (Ok(stored), Ok(now)) if stored == now => eprintln!("xtask: golden: {name}: the same"),
            _ => failed.push(format!("{name}: not as {} (drawn now: {})", path.display(), file.display())),
        }
    }
    Ok(failed)
}

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

/// `catnip-preview` from Catnip's checkout, with its own toolchain.
fn preview(catnip: &Path, arguments: &[String]) -> Result<()> {
    let mut cmd = Command::new("cargo");
    cmd.args(["run", "-q", "-p", "catnip-preview", "--"]).args(arguments).current_dir(catnip);
    for var in ["CARGO", "CARGO_TARGET_DIR", "RUSTC", "RUSTDOC", "RUSTUP_TOOLCHAIN"] {
        cmd.env_remove(var);
    }
    crate::run(&mut cmd).context("catnip-preview")
}

fn save(path: &Path, (width, height): (u32, u32), rgb: &[u8]) -> Result<()> {
    let image = image::RgbImage::from_raw(width, height, rgb.to_vec()).context("an RGB picture of that size")?;
    image.save_with_format(path, image::ImageFormat::Png).with_context(|| format!("writing {}", path.display()))
}

fn load(path: &Path) -> Result<((u32, u32), Vec<u8>)> {
    let image = image::open(path).with_context(|| format!("reading {}", path.display()))?.to_rgb8();
    Ok((image.dimensions(), image.into_raw()))
}
