//! Cards, as `mlemd` will see them: what they show, and drawing on them
//! with one atomic commit, first without a mode-set.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::os::fd::{AsFd, BorrowedFd};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use drm::buffer::DrmFourcc;
use drm::control::{AtomicCommitFlags, Device as _, ResourceHandle, atomic, connector, property};

pub struct Card(File);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl drm::Device for Card {}
impl drm::control::Device for Card {}

impl Card {
    pub fn open(path: &Path) -> Result<Self> {
        let card =
            Self(OpenOptions::new().read(true).write(true).open(path).with_context(|| path.display().to_string())?);
        // Opening a card that has no master makes this one its master:
        // only a probe that draws keeps it.
        let _ = drm::Device::release_master_lock(&card);
        // ACTIVE and MODE_ID are only there for atomic clients.
        let _ = drm::Device::set_client_capability(&card, drm::ClientCapability::Atomic, true);
        Ok(card)
    }

    pub fn driver(&self) -> String {
        drm::Device::get_driver(self).map_or("?".to_owned(), |driver| driver.name().to_string_lossy().into_owned())
    }

    /// `simpledrm, CRTC 0: 1280x800, framebuffer 40, ACTIVE 1`, for each CRTC.
    pub fn describe(&self) -> String {
        let mut parts = vec![self.driver()];
        let crtcs = self.resource_handles().map(|handles| handles.crtcs().to_vec()).unwrap_or_default();
        for (n, crtc) in crtcs.iter().enumerate() {
            let Ok(info) = self.get_crtc(*crtc) else { continue };
            let mode = info.mode().map_or("no mode".to_owned(), |mode| format!("{}x{}", mode.size().0, mode.size().1));
            let framebuffer =
                info.framebuffer().map_or("no framebuffer".to_owned(), |fb| format!("framebuffer {}", u32::from(fb)));
            let active = properties(self, *crtc).ok().and_then(|props| props.get("ACTIVE").map(|(_, value)| *value));
            parts.push(format!(
                "CRTC {n}: {mode}, {framebuffer}, ACTIVE {}",
                active.map_or("?".to_owned(), |v| v.to_string())
            ));
        }
        parts.join("; ")
    }
}

/// Each card in /dev/dri, described.
pub fn list() -> Vec<String> {
    cards().into_iter().map(|(path, card)| format!("{} {}", path.display(), card.describe())).collect()
}

fn cards() -> Vec<(PathBuf, Card)> {
    let mut paths: Vec<PathBuf> = fs::read_dir("/dev/dri")
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with("card")))
        .collect();
    paths.sort();
    paths.into_iter().filter_map(|path| Card::open(&path).ok().map(|card| (path, card))).collect()
}

/// Waits for a card driven by `driver`.
pub fn wait_for(driver: &str, timeout: Duration) -> Result<PathBuf> {
    let deadline = Instant::now() + timeout;
    loop {
        // A driver's DRM name may differ from its module's: bochs is "bochs-drm".
        if let Some((path, _)) = cards().into_iter().find(|(_, card)| card.driver().starts_with(driver)) {
            return Ok(path);
        }
        if Instant::now() > deadline {
            bail!("no card driven by {driver} within {} s", timeout.as_secs());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// The card of the real driver, once it is there, as `mlemd` would take it;
/// `simpledrm`'s if there is no other within the time.
pub fn real_or_simple(timeout: Duration) -> Result<PathBuf> {
    let deadline = Instant::now() + timeout;
    loop {
        let cards = cards();
        if let Some((path, _)) = cards.iter().find(|(_, card)| card.driver() != "simpledrm") {
            return Ok(path.clone());
        }
        if Instant::now() > deadline {
            return cards.into_iter().next().map(|(path, _)| path).context("no card at all");
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// Run as `mlem-vm-probes paint CARD RRGGBB|@FILE`: fills the first output
/// with the colour, or with the frame in the file, in one atomic commit
/// without a mode-set if the card takes one, and otherwise with one. Then leaves with `CLOSEFB` and exits without
/// cleaning up, as `mlemd` will (docs/design/handoff.md, "Rules", 8). Says
/// what happened on its standard output, as `fact` lines.
pub fn paint_and_leave(args: &[String]) -> Result<()> {
    let [path, picture] = args else { bail!("paint CARD RRGGBB|@FILE") };
    let card = Card::open(Path::new(path))?;
    let deadline = Instant::now() + Duration::from_secs(2);
    // The monitor may hold master for a moment, after it opens the card.
    while let Err(e) = drm::Device::acquire_master_lock(&card) {
        if Instant::now() > deadline {
            return Err(e).context("becoming the card's master");
        }
        thread::sleep(Duration::from_millis(5));
    }
    drm::Device::set_client_capability(&card, drm::ClientCapability::UniversalPlanes, true)?;
    drm::Device::set_client_capability(&card, drm::ClientCapability::Atomic, true)
        .context("the card has no atomic commits")?;

    let handles = card.resource_handles()?;
    let Output { crtc, connector, mode, lit } = output(&card)?;
    println!(
        "fact output: CRTC {} {} a mode, connector {:?}; drawing at {}x{}",
        u32::from(crtc),
        if lit { "has" } else { "has not" },
        connector.interface(),
        mode.size().0,
        mode.size().1
    );
    let plane = card
        .plane_handles()?
        .into_iter()
        .find(|plane| {
            properties(&card, *plane).is_ok_and(|props| props.get("type").is_some_and(|(_, kind)| *kind == 1))
                && card.get_plane(*plane).is_ok_and(|info| {
                    info.crtc() == Some(crtc) || handles.filter_crtcs(info.possible_crtcs()).contains(&crtc)
                })
        })
        .context("no primary plane for the CRTC")?;

    let (width, height) = (u32::from(mode.size().0), u32::from(mode.size().1));
    let mut buffer = card.create_dumb_buffer((width, height), DrmFourcc::Xrgb8888, 32)?;
    let pitch = drm::buffer::Buffer::pitch(&buffer) as usize;
    {
        let mut map = card.map_dumb_buffer(&mut buffer)?;
        let row = width as usize * 4;
        if let Some(file) = picture.strip_prefix('@') {
            // A frame of exactly this size, in XRGB8888, as the renderer drew it.
            let frame = fs::read(file).with_context(|| format!("reading {file}"))?;
            if frame.len() != row * height as usize {
                bail!("{file} is not a frame of {width}x{height}");
            }
            for (to, from) in map.as_mut().chunks_exact_mut(pitch).zip(frame.chunks_exact(row)) {
                to[..row].copy_from_slice(from);
            }
        } else {
            let colour = u32::from_str_radix(picture, 16).context("a colour as RRGGBB")?;
            for pixel in map.as_mut().as_chunks_mut::<4>().0 {
                *pixel = colour.to_le_bytes();
            }
        }
    }
    let framebuffer = card.add_framebuffer(&buffer, 24, 32)?;

    let props = properties(&card, plane)?;
    let prop =
        |name: &str| props.get(name).map(|(handle, _)| *handle).with_context(|| format!("the plane has no {name}"));
    let mut plain = atomic::AtomicModeReq::new();
    plain.add_property(plane, prop("FB_ID")?, property::Value::Framebuffer(Some(framebuffer)));
    plain.add_property(plane, prop("CRTC_ID")?, property::Value::CRTC(Some(crtc)));
    for (name, value) in
        [("SRC_X", 0), ("SRC_Y", 0), ("SRC_W", u64::from(width) << 16), ("SRC_H", u64::from(height) << 16)]
    {
        plain.add_property(plane, prop(name)?, property::Value::UnsignedRange(value));
    }
    for (name, value) in [("CRTC_X", 0), ("CRTC_Y", 0)] {
        plain.add_property(plane, prop(name)?, property::Value::SignedRange(value));
    }
    for (name, value) in [("CRTC_W", width), ("CRTC_H", height)] {
        plain.add_property(plane, prop(name)?, property::Value::UnsignedRange(u64::from(value)));
    }
    // The CRTC and the connector say what they say already, if the output is lit: the same mode is no
    // mode-set. A CRTC that is off has to be switched on, and that is one.
    let crtc_props = properties(&card, crtc)?;
    let connector_props = properties(&card, connector.handle())?;
    let get = |props: &HashMap<String, (property::Handle, u64)>, name: &str| {
        props.get(name).map(|(handle, _)| *handle).with_context(|| format!("no property {name}"))
    };
    let mut full = plain;
    full.add_property(crtc, get(&crtc_props, "ACTIVE")?, property::Value::Boolean(true));
    full.add_property(crtc, get(&crtc_props, "MODE_ID")?, card.create_property_blob(&mode)?);
    full.add_property(connector.handle(), get(&connector_props, "CRTC_ID")?, property::Value::CRTC(Some(crtc)));
    match card.atomic_commit(AtomicCommitFlags::TEST_ONLY, full.clone()) {
        Ok(()) => {
            println!("fact test without a mode-set: accepted");
            match card.atomic_commit(AtomicCommitFlags::empty(), full) {
                Ok(()) => println!("fact commit without a mode-set: done"),
                Err(e) => println!("fact commit without a mode-set: failed, {e}"),
            }
        }
        Err(e) => {
            println!("fact test without a mode-set: refused, {e}");
            match card.atomic_commit(AtomicCommitFlags::ALLOW_MODESET, full) {
                Ok(()) => println!("fact commit with a mode-set: done"),
                Err(e) => println!("fact commit with a mode-set: failed, {e}"),
            }
        }
    }
    match close_framebuffer(&card, u32::from(framebuffer)) {
        Ok(()) => println!("fact closefb: done"),
        Err(e) => println!("fact closefb: failed, {e}"),
    }
    // No clean-up: the kernel keeps the framebuffer that CLOSEFB let go.
    std::process::exit(0)
}

/// The output a probe draws on: the CRTC that has a mode, else the first
/// CRTC, with the first connected connector; and the mode to draw at.
struct Output {
    crtc: drm::control::crtc::Handle,
    connector: connector::Info,
    mode: drm::control::Mode,
    lit: bool,
}

fn output(card: &Card) -> Result<Output> {
    let handles = card.resource_handles()?;
    // The output: the CRTC that has a mode, else the first connected connector's.
    let lit = handles.crtcs().iter().copied().find(|crtc| card.get_crtc(*crtc).is_ok_and(|info| info.mode().is_some()));
    let connector = handles
        .connectors()
        .iter()
        .filter_map(|handle| card.get_connector(*handle, false).ok())
        .find(|info| info.state() == connector::State::Connected)
        .context("no connected connector")?;
    let crtc = match lit {
        Some(crtc) => crtc,
        None => *handles.crtcs().first().context("no CRTC")?,
    };
    let mode = match card.get_crtc(crtc)?.mode() {
        Some(mode) => mode,
        None => {
            let modes = connector.modes();
            *modes
                .iter()
                .find(|mode| mode.mode_type().contains(drm::control::ModeTypeFlags::PREFERRED))
                .or(modes.first())
                .context("the connector has no mode")?
        }
    };
    Ok(Output { crtc, connector, mode, lit: lit.is_some() })
}

/// The size `paint` draws at on this card.
pub fn output_size(path: &Path) -> Result<(u32, u32)> {
    let card = Card::open(path)?;
    let mode = output(&card)?.mode;
    Ok((u32::from(mode.size().0), u32::from(mode.size().1)))
}

/// A handle's properties by name, with their values.
fn properties(card: &Card, handle: impl ResourceHandle) -> Result<HashMap<String, (property::Handle, u64)>> {
    let set = card.get_properties(handle)?;
    let (handles, values) = set.as_props_and_values();
    let mut map = HashMap::new();
    for (handle, value) in handles.iter().zip(values) {
        let info = card.get_property(*handle)?;
        map.insert(info.name().to_string_lossy().into_owned(), (*handle, *value));
    }
    Ok(map)
}

/// `DRM_IOCTL_MODE_CLOSEFB` (Linux 6.8): lets go of a framebuffer and
/// leaves it on the screen, where `RMFB` would switch the plane off.
fn close_framebuffer(card: &Card, framebuffer: u32) -> std::io::Result<()> {
    #[repr(C)]
    struct CloseFb {
        fb_id: u32,
        pad: u32,
    }
    const CLOSEFB: rustix::ioctl::Opcode = rustix::ioctl::opcode::read_write::<CloseFb>(b'd', 0xD0);
    let mut arg = CloseFb { fb_id: framebuffer, pad: 0 };
    // SAFETY: CLOSEFB reads and writes a `struct drm_mode_closefb`, which
    // `CloseFb` lays out the same.
    let updater = unsafe { rustix::ioctl::Updater::<CLOSEFB, CloseFb>::new(&mut arg) };
    // SAFETY: the card is a DRM device, and `arg` lives across the call.
    unsafe { rustix::ioctl::ioctl(card, updater) }?;
    Ok(())
}
