//! Graphics cards through the kernel's mode setting (docs/design/rendering.md,
//! "Finding the screens", and docs/design/handoff.md, "Rules").
//!
//! A [`Card`] is a DRM device, a [`Head`] one of its connected outputs as
//! Mlem found it, and a [`Screen`] a head with two dumb buffers that frames
//! are drawn into and shown with atomic commits. Which outputs to use, and
//! what to draw, is decided elsewhere; the one decision made here is rule
//! 1: a lit output is given a mode-set only if its driver takes no frame
//! without one.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::ptr::NonNull;

use drm::buffer::{Buffer as _, DrmFourcc};
use drm::control::dumbbuffer::DumbBuffer;
use drm::control::{
    AtomicCommitFlags, Device as ControlDevice, Event, Mode, ModeTypeFlags, ResourceHandle, atomic, connector, crtc,
    framebuffer, plane, property,
};
use rustix::io::Errno;
use rustix::mm::{MapFlags, ProtFlags};

use crate::dir::{Access, Dir};

/// What `XRGB8888` looks like to `DRM_IOCTL_MODE_ADDFB`.
const DEPTH: u32 = 24;
const BITS: u32 = 32;

/// The driver that shows the firmware's framebuffer until the real one takes over.
pub const SIMPLEDRM: &str = "simpledrm";

/// Whether opening a card failed only because the driver is still
/// registering it: its uevent comes before the card can be opened, and
/// for a moment it answers `ENODEV` *(VM)*. Try again shortly.
pub fn not_ready(error: &io::Error) -> bool {
    crate::dir::os_error(error) == Some(rustix::io::Errno::NODEV.raw_os_error())
}

/// An open graphics card.
#[derive(Debug)]
pub struct Card {
    file: File,
    driver: String,
}

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}

impl drm::Device for Card {}
impl ControlDevice for Card {}

impl Card {
    /// Opens `dri/cardN` under `/dev`. Fails for a card without atomic
    /// commits: Mlem does not draw on those (docs/design/README.md, "Key decisions").
    pub fn open(dev: &Dir, name: &str) -> io::Result<Self> {
        let file = dev.file(name, Access::ReadWrite)?;
        let mut card = Self { file, driver: String::new() };
        card.driver = drm::Device::get_driver(&card)
            .map_or_else(|_| "?".to_owned(), |driver| driver.name().to_string_lossy().into_owned());
        drm::Device::set_client_capability(&card, drm::ClientCapability::UniversalPlanes, true)?;
        drm::Device::set_client_capability(&card, drm::ClientCapability::Atomic, true)
            .map_err(|e| io::Error::new(e.kind(), format!("{} has no atomic commits: {e}", card.driver)))?;
        Ok(card)
    }

    /// The driver's name, such as `virtio_gpu`. It can differ from its
    /// module's: `bochs` calls itself `bochs-drm` *(VM)*.
    pub fn driver(&self) -> &str {
        &self.driver
    }

    pub fn is_simpledrm(&self) -> bool {
        self.driver == SIMPLEDRM
    }

    /// Becomes the card's master, which only one process can be. Opening a
    /// card without a master makes the opener its master already.
    pub fn take_master(&self) -> io::Result<()> {
        drm::Device::acquire_master_lock(self)
    }

    pub fn drop_master(&self) -> io::Result<()> {
        match drm::Device::release_master_lock(self) {
            // Not the master: nothing to give up.
            Err(e) if e.raw_os_error() == Some(libc::EINVAL) => Ok(()),
            result => result,
        }
    }

    /// The connected outputs, with how each is driven now. A dark output
    /// is given a mode of the size `keep`, if it has one: the size the
    /// firmware and Catnip left, which the real driver's output should keep
    /// after it has taken over from simpledrm (docs/design/handoff.md, "What
    /// M1 found"). Otherwise, and if another output of the card is lit and
    /// so has that picture already, its preferred mode (rule 4).
    pub fn heads(&self, keep: Option<(u16, u16)>) -> io::Result<Vec<Head>> {
        let resources = self.resource_handles()?;
        let mut heads: Vec<Head> = Vec::new();
        let simple = self.is_simpledrm();
        let shows = |crtc: &crtc::Info| crtc.mode().is_some() && crtc.framebuffer().is_some();
        let any_lit = resources.crtcs().iter().any(|crtc| self.get_crtc(*crtc).is_ok_and(|info| shows(&info)));
        let keep = keep.filter(|_| !any_lit);
        for &handle in resources.connectors() {
            let mut info = self.get_connector(handle, false)?;
            // The kernel may not have asked the monitor yet.
            if info.state() == connector::State::Unknown
                || (info.state() == connector::State::Connected && info.modes().is_empty())
            {
                info = self.get_connector(handle, true)?;
            }
            if info.state() != connector::State::Connected || info.modes().is_empty() {
                continue;
            }
            let current = info
                .current_encoder()
                .and_then(|encoder| self.get_encoder(encoder).ok())
                .and_then(|encoder| encoder.crtc())
                .filter(|crtc| resources.crtcs().contains(crtc));
            let possible: Vec<crtc::Handle> = info
                .encoders()
                .iter()
                .filter_map(|encoder| self.get_encoder(*encoder).ok())
                .flat_map(|encoder| resources.filter_crtcs(encoder.possible_crtcs()))
                .collect();
            let taken = |crtc: &crtc::Handle| heads.iter().any(|head| head.crtc == *crtc);
            let Some(crtc) = current.or_else(|| possible.iter().copied().find(|crtc| !taken(crtc))) else {
                continue;
            };
            let crtc_info = self.get_crtc(crtc)?;
            // Lit: it shows a picture that is not Mlem's, the firmware's or the
            // kernel's. simpledrm's CRTC may say it is off while the firmware's
            // picture is on screen (VM), so it counts as lit whatever it says.
            let shows = shows(&crtc_info);
            let lit = shows || simple;
            let preferred = || {
                let modes = info.modes();
                modes.iter().find(|mode| mode.mode_type().contains(ModeTypeFlags::PREFERRED)).or(modes.first()).copied()
            };
            let kept = || info.modes().iter().find(|mode| Some(mode.size()) == keep).copied();
            // Rule 2: keep the mode that is lit.
            let Some(mode) = crtc_info.mode().filter(|_| shows).or_else(kept).or_else(preferred) else { continue };
            let Some(plane) = self.primary_plane(crtc, &resources)? else { continue };
            heads.push(Head { connector: handle, name: info.to_string(), crtc, plane, mode, lit, simple });
        }
        Ok(heads)
    }

    /// The CRTCs whose frame has gone on screen since the last call.
    pub fn flips(&self) -> io::Result<Vec<crtc::Handle>> {
        match self.receive_events() {
            Ok(events) => Ok(events
                .filter_map(|event| match event {
                    Event::PageFlip(flip) => Some(flip.crtc),
                    _ => None,
                })
                .collect()),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    /// The primary plane that drives `crtc`: the one on it now, else the
    /// first that can.
    fn primary_plane(
        &self,
        crtc: crtc::Handle,
        resources: &drm::control::ResourceHandles,
    ) -> io::Result<Option<plane::Handle>> {
        let mut usable = None;
        for plane in self.plane_handles()? {
            let props = Properties::of(self, plane)?;
            // DRM_PLANE_TYPE_PRIMARY
            if props.value("type") != Some(1) {
                continue;
            }
            let info = self.get_plane(plane)?;
            if info.crtc() == Some(crtc) {
                return Ok(Some(plane));
            }
            if usable.is_none() && resources.filter_crtcs(info.possible_crtcs()).contains(&crtc) {
                usable = Some(plane);
            }
        }
        Ok(usable)
    }
}

/// A connected output, as Mlem found it.
#[derive(Debug, Clone)]
pub struct Head {
    pub connector: connector::Handle,
    /// Such as `Virtual-1` or `eDP-1`.
    pub name: String,
    pub crtc: crtc::Handle,
    pub plane: plane::Handle,
    /// The mode it has, if lit, else the monitor's preferred one.
    pub mode: Mode,
    /// It showed a picture when Mlem found it (docs/design/rendering.md,
    /// "Finding the screens").
    pub lit: bool,
    /// It belongs to `simpledrm`, which shows the firmware's framebuffer.
    pub simple: bool,
}

impl Head {
    pub fn size(&self) -> (u32, u32) {
        let (width, height) = self.mode.size();
        (u32::from(width), u32::from(height))
    }

    /// Whether a mode-set costs nothing that can be seen: on a dark output,
    /// and on simpledrm's, where it changes nothing on screen (VM). On any
    /// other it is a black moment, and the last resort (docs/design/handoff.md,
    /// "Rules", rule 1).
    pub fn mode_set_is_free(&self) -> bool {
        !self.lit || self.simple
    }
}

/// The property handles of an object, by name, with their values then.
struct Properties(Vec<(String, property::Handle, u64)>);

impl Properties {
    fn of(card: &Card, handle: impl ResourceHandle) -> io::Result<Self> {
        let set = card.get_properties(handle)?;
        let (handles, values) = set.as_props_and_values();
        let mut all = Vec::with_capacity(handles.len());
        for (handle, value) in handles.iter().zip(values) {
            let info = card.get_property(*handle)?;
            all.push((info.name().to_string_lossy().into_owned(), *handle, *value));
        }
        Ok(Self(all))
    }

    fn handle(&self, name: &str) -> io::Result<property::Handle> {
        self.0
            .iter()
            .find(|(own, _, _)| own == name)
            .map(|(_, handle, _)| *handle)
            .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, format!("no property {name}")))
    }

    fn value(&self, name: &str) -> Option<u64> {
        self.0.iter().find(|(own, _, _)| own == name).map(|(_, _, value)| *value)
    }
}

/// A buffer the size of the screen, mapped into this process.
#[derive(Debug)]
struct Buffer {
    dumb: Option<DumbBuffer>,
    framebuffer: framebuffer::Handle,
    map: Mapping,
}

/// Memory of a dumb buffer, mapped for as long as this lives.
#[derive(Debug)]
struct Mapping {
    at: NonNull<u8>,
    len: usize,
}

impl Mapping {
    fn new(card: &Card, buffer: &DumbBuffer) -> io::Result<Self> {
        let handle = u32::from(buffer.handle());
        let offset = drm_ffi::mode::dumbbuffer::map(card.as_fd(), handle, 0, 0)?.offset;
        let (width, height) = buffer.size();
        let len = buffer.pitch() as usize * height as usize;
        if len == 0 || width == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "an empty buffer"));
        }
        // SAFETY: a new mapping, at an address the kernel chooses, of the
        // buffer's memory at the offset the kernel gave for it.
        let at = unsafe {
            rustix::mm::mmap(
                std::ptr::null_mut(),
                len,
                ProtFlags::READ | ProtFlags::WRITE,
                MapFlags::SHARED,
                card,
                offset,
            )
        }?;
        let at = NonNull::new(at.cast::<u8>()).ok_or_else(|| io::Error::other("mmap returned null"))?;
        Ok(Self { at, len })
    }

    fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: `at` maps `len` bytes for as long as `self` lives, and the
        // `&mut self` borrow keeps anyone else from making a slice of them.
        unsafe { std::slice::from_raw_parts_mut(self.at.as_ptr(), self.len) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: the mapping was made by `mmap` with this address and
        // length, and no slice of it outlives `self`.
        let _ = unsafe { rustix::mm::munmap(self.at.as_ptr().cast(), self.len) };
    }
}

/// A frame to draw into: `XRGB8888`, `pitch` bytes a row.
#[derive(Debug)]
pub struct Canvas<'a> {
    pub pixels: &'a mut [u8],
    pub width: u32,
    pub height: u32,
    pub pitch: usize,
}

/// What a commit did, for the log (docs/design/robustness.md, "Logging").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Committed {
    pub framebuffer: u32,
    /// It needed a mode-set: a black moment, unless [`Head::mode_set_is_free`].
    pub mode_set: bool,
    /// A page-flip event will say when it is on screen. Without one, it is
    /// there when the commit returns.
    pub event: bool,
}

/// Why a frame could not be shown.
#[derive(Debug)]
pub enum CommitError {
    /// The output is lit, and takes the frame neither without a mode-set
    /// nor with one. It keeps what it shows.
    Refused(io::Error),
    /// Somebody else is the card's master.
    NotMaster,
    /// The card has gone.
    Gone,
    Failed(io::Error),
}

impl std::fmt::Display for CommitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(e) => write!(f, "it is lit, and refuses one even with a mode-set ({e})"),
            Self::NotMaster => write!(f, "another process is the card's master"),
            Self::Gone => write!(f, "the card has gone"),
            Self::Failed(e) => write!(f, "{e}"),
        }
    }
}

/// An output with two buffers: one on screen, the next frame in the other.
#[derive(Debug)]
pub struct Screen {
    head: Head,
    buffers: [Buffer; 2],
    /// Which buffer is on screen: none of Mlem's before the first commit.
    front: Option<usize>,
    plane: Properties,
    crtc: Properties,
    connector: Properties,
}

impl std::fmt::Debug for Properties {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} properties", self.0.len())
    }
}

impl Screen {
    pub fn new(card: &Card, head: Head) -> io::Result<Self> {
        let size = head.size();
        let make = || -> io::Result<Buffer> {
            let dumb = card.create_dumb_buffer(size, DrmFourcc::Xrgb8888, BITS)?;
            let framebuffer = match card.add_framebuffer(&dumb, DEPTH, BITS) {
                Ok(framebuffer) => framebuffer,
                Err(e) => {
                    let _ = card.destroy_dumb_buffer(dumb);
                    return Err(e);
                }
            };
            let map = match Mapping::new(card, &dumb) {
                Ok(map) => map,
                Err(e) => {
                    let _ = card.destroy_framebuffer(framebuffer);
                    let _ = card.destroy_dumb_buffer(dumb);
                    return Err(e);
                }
            };
            Ok(Buffer { dumb: Some(dumb), framebuffer, map })
        };
        let first = make()?;
        let second = match make() {
            Ok(second) => second,
            Err(e) => {
                release(card, first, false);
                return Err(e);
            }
        };
        Ok(Self {
            plane: Properties::of(card, head.plane)?,
            crtc: Properties::of(card, head.crtc)?,
            connector: Properties::of(card, head.connector)?,
            head,
            buffers: [first, second],
            front: None,
        })
    }

    pub fn head(&self) -> &Head {
        &self.head
    }

    /// Whether Mlem has put a frame of its own on it yet.
    pub fn shown(&self) -> bool {
        self.front.is_some()
    }

    /// Somebody else has shown frames on it since, as after a switch to
    /// another VT: the next commit sets the plane, the CRTC and the
    /// connector again, as the first one did.
    pub fn forget_shown(&mut self) {
        self.front = None;
    }

    /// The buffer that is not on screen, to draw the next frame into.
    pub fn back(&mut self) -> Canvas<'_> {
        let index = self.back_index();
        let (width, height) = self.head.size();
        let buffer = &mut self.buffers[index];
        let pitch = buffer.dumb.as_ref().map_or(width as usize * 4, |dumb| dumb.pitch() as usize);
        Canvas { pixels: buffer.map.bytes(), width, height, pitch }
    }

    /// Shows the back buffer. The first commit to an output is tried
    /// without a mode-set, and given one only if the driver refuses that
    /// (rule 1). `i915` does, on a panel that the firmware lit *(laptop)*:
    /// without the mode-set, nothing of Mlem would be seen there, a prompt
    /// for a passphrase included.
    pub fn commit(&mut self, card: &Card) -> Result<Committed, CommitError> {
        let back = self.back_index();
        let framebuffer = self.buffers[back].framebuffer;
        let event = AtomicCommitFlags::PAGE_FLIP_EVENT | AtomicCommitFlags::NONBLOCK;
        let committed = if self.front.is_none() {
            let request = self.full_request(card, framebuffer).map_err(CommitError::Failed)?;
            match card.atomic_commit(AtomicCommitFlags::TEST_ONLY, request.clone()) {
                Ok(()) => {
                    commit(card, event, request)?;
                    Committed { framebuffer: framebuffer.into(), mode_set: false, event: true }
                }
                Err(e) if is_access(&e) => return Err(CommitError::NotMaster),
                Err(_) => {
                    // Not made dark for a frame that would not come.
                    let test = AtomicCommitFlags::TEST_ONLY | AtomicCommitFlags::ALLOW_MODESET;
                    if !self.head.mode_set_is_free()
                        && let Err(e) = card.atomic_commit(test, request.clone())
                    {
                        return Err(CommitError::Refused(e));
                    }
                    commit(card, AtomicCommitFlags::ALLOW_MODESET, request)?;
                    Committed { framebuffer: framebuffer.into(), mode_set: true, event: false }
                }
            }
        } else {
            let mut request = atomic::AtomicModeReq::new();
            let fb_id = self.plane.handle("FB_ID").map_err(CommitError::Failed)?;
            request.add_property(self.head.plane, fb_id, property::Value::Framebuffer(Some(framebuffer)));
            match commit(card, event, request.clone()) {
                Ok(()) => Committed { framebuffer: framebuffer.into(), mode_set: false, event: true },
                // A driver without page-flip events (no vblank).
                Err(CommitError::Failed(e)) if e.raw_os_error() == Some(libc::EINVAL) => {
                    commit(card, AtomicCommitFlags::empty(), request)?;
                    Committed { framebuffer: framebuffer.into(), mode_set: false, event: false }
                }
                Err(e) => return Err(e),
            }
        };
        self.front = Some(back);
        Ok(committed)
    }

    /// Lets go of the buffers. With `keep`, the one on screen stays there,
    /// with `DRM_IOCTL_MODE_CLOSEFB` (rule 8): closing the card, or `RMFB`,
    /// would switch the plane off.
    pub fn close(self, card: &Card, keep: bool) {
        let front = self.front;
        for (index, buffer) in self.buffers.into_iter().enumerate() {
            release(card, buffer, keep && front == Some(index));
        }
    }

    fn back_index(&self) -> usize {
        match self.front {
            Some(front) => 1 - front,
            None => 0,
        }
    }

    /// The plane, the CRTC with the head's mode, and the connector: with
    /// the mode the output has, no mode-set (docs/design/handoff.md, "What
    /// M0 found").
    fn full_request(&self, card: &Card, framebuffer: framebuffer::Handle) -> io::Result<atomic::AtomicModeReq> {
        let (width, height) = self.head.size();
        let (plane, crtc) = (self.head.plane, self.head.crtc);
        let mut request = atomic::AtomicModeReq::new();
        request.add_property(plane, self.plane.handle("FB_ID")?, property::Value::Framebuffer(Some(framebuffer)));
        request.add_property(plane, self.plane.handle("CRTC_ID")?, property::Value::CRTC(Some(crtc)));
        for (name, value) in
            [("SRC_X", 0), ("SRC_Y", 0), ("SRC_W", u64::from(width) << 16), ("SRC_H", u64::from(height) << 16)]
        {
            request.add_property(plane, self.plane.handle(name)?, property::Value::UnsignedRange(value));
        }
        for (name, value) in [("CRTC_X", 0), ("CRTC_Y", 0)] {
            request.add_property(plane, self.plane.handle(name)?, property::Value::SignedRange(value));
        }
        for (name, value) in [("CRTC_W", width), ("CRTC_H", height)] {
            request.add_property(plane, self.plane.handle(name)?, property::Value::UnsignedRange(value.into()));
        }
        request.add_property(crtc, self.crtc.handle("ACTIVE")?, property::Value::Boolean(true));
        request.add_property(crtc, self.crtc.handle("MODE_ID")?, card.create_property_blob(&self.head.mode)?);
        let connector_crtc = self.connector.handle("CRTC_ID")?;
        request.add_property(self.head.connector, connector_crtc, property::Value::CRTC(Some(crtc)));
        Ok(request)
    }
}

fn commit(card: &Card, flags: AtomicCommitFlags, request: atomic::AtomicModeReq) -> Result<(), CommitError> {
    card.atomic_commit(flags, request).map_err(|e| {
        if is_access(&e) {
            CommitError::NotMaster
        } else if e.raw_os_error() == Some(libc::ENODEV) {
            CommitError::Gone
        } else {
            CommitError::Failed(e)
        }
    })
}

/// `EACCES` or `EPERM`: somebody else is master, as after `deactivate`.
fn is_access(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(libc::EACCES | libc::EPERM))
}

/// Unmaps a buffer and gives it back. With `keep`, its framebuffer stays on
/// screen until the next program shows one of its own.
fn release(card: &Card, buffer: Buffer, keep: bool) {
    let Buffer { dumb, framebuffer, map } = buffer;
    drop(map);
    if keep {
        if close_framebuffer(card, framebuffer.into()).is_err() {
            // A kernel before 6.8: the frame stays only while the card is open.
            return;
        }
    } else {
        let _ = card.destroy_framebuffer(framebuffer);
    }
    if let Some(dumb) = dumb {
        let _ = card.destroy_dumb_buffer(dumb);
    }
}

/// `DRM_IOCTL_MODE_CLOSEFB` (Linux 6.8): lets go of a framebuffer and
/// leaves it on the screen, where `RMFB` would switch the plane off.
pub fn close_framebuffer(card: &Card, framebuffer: u32) -> io::Result<()> {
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
    match unsafe { rustix::ioctl::ioctl(card, updater) } {
        Ok(()) => Ok(()),
        Err(Errno::INTR) => close_framebuffer(card, framebuffer),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn closefb_has_the_kernels_number() {
        // DRM_IOWR(0xD0, struct drm_mode_closefb), 8 bytes.
        let opcode = rustix::ioctl::opcode::read_write::<[u32; 2]>(b'd', 0xD0);
        assert_eq!(opcode, 0xc008_64d0);
    }
}
