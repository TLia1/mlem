//! The monitor (docs/development/testing.md, "Seeing a gap"): what each
//! screen of the test VM shows, moment by moment, from early in the
//! initramfs until the VM stops. From Mrrp's (Mrrp's `picture.rs`).
//!
//! A real-time loop asks every card, every 0.4 ms, which framebuffer each
//! CRTC shows and in which mode, and writes a line for each change to the
//! VM's port `mlem.monitor`. It cannot see what is in a framebuffer; the
//! camera on the host can. A pause longer than 10 ms between two looks is
//! written down too: a gap could have hidden there.
//!
//! It follows cards as they come and go (`simpledrm`, then the real
//! driver), and gives up DRM master at once after opening one, or nobody
//! else could draw. Like `mlemd`, it opens `/dev` and `/sys` once and uses
//! no absolute path afterwards, so that it goes on across the switch to the
//! real root (docs/design/architecture.md, "Across the switch to the real
//! root"). Started as `@mlem-vm-monitor`, systemd leaves it alone there.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use drm::control::{Device as _, crtc, framebuffer};
use rustix::fs::{Dir, Mode, OFlags, openat};
use rustix::mount::{MountFlags, mount};
use rustix::time::{ClockId, clock_gettime};

const LOOK_EVERY: Duration = Duration::from_micros(400);
/// Looks for new cards this often. A card that goes away is noticed at once.
const NEW_CARDS_EVERY: Duration = Duration::from_millis(50);
/// A pause this long between two looks could hide a gap.
const BLINK: Duration = Duration::from_millis(10);

struct Card {
    name: String,
    file: File,
    driver: String,
    crtcs: Vec<crtc::Handle>,
}

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}

impl drm::Device for Card {}
impl drm::control::Device for Card {}

/// What a CRTC shows: its mode, if it is on, and its framebuffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Shown {
    mode: Option<(u16, u16)>,
    framebuffer: Option<framebuffer::Handle>,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("mlem-vm-monitor: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> io::Result<()> {
    let dev = open_dir(None, "/dev")?;
    let sys = open_dir(None, "/sys")?;
    let mut port = open_port(&dev, &sys)?;
    // Who has made a framebuffer is in debugfs, which the initramfs does not mount.
    let _ = mount("debugfs", "/sys/kernel/debug", "debugfs", MountFlags::empty(), None);
    if let Err(e) = realtime() {
        writeln!(port, "{} cannot run in real time: {e}", now())?;
    }
    writeln!(port, "{} watching", now())?;

    let mut cards: Vec<Card> = Vec::new();
    let mut seen: BTreeMap<(String, u32), Shown> = BTreeMap::new();
    let mut vt = None;
    let (mut looked, mut scanned) = (Instant::now(), Instant::now() - NEW_CARDS_EVERY);
    loop {
        let start = Instant::now();
        let pause = start.duration_since(looked);
        if pause > BLINK {
            writeln!(port, "{} nobody looked for {:.1} ms", now(), pause.as_secs_f64() * 1000.0)?;
        }
        if start.duration_since(scanned) >= NEW_CARDS_EVERY {
            scanned = start;
            for card in find_cards(&dev, &cards)? {
                writeln!(port, "{} {} {}: found, {} CRTCs", now(), card.name, card.driver, card.crtcs.len())?;
                cards.push(card);
            }
        }
        let mut line = String::new();
        let mut gone = Vec::new();
        for (i, card) in cards.iter().enumerate() {
            for (n, crtc) in card.crtcs.iter().enumerate() {
                let shown = match card.get_crtc(*crtc) {
                    Ok(info) => Shown { mode: info.mode().map(|mode| mode.size()), framebuffer: info.framebuffer() },
                    Err(_) => {
                        gone.push(i);
                        break;
                    }
                };
                let key = (card.name.clone(), u32::from(*crtc));
                if seen.get(&key) != Some(&shown) {
                    seen.insert(key, shown);
                    let _ = write!(
                        line,
                        "{} {} {} CRTC {n}: {}",
                        now(),
                        card.name,
                        card.driver,
                        describe(&sys, card, shown)
                    );
                    line.push('\n');
                }
            }
        }
        for i in gone.into_iter().rev() {
            let card = cards.remove(i);
            seen.retain(|(name, _), _| *name != card.name);
            let _ = writeln!(line, "{} {} {}: gone", now(), card.name, card.driver);
        }
        let active = active_vt(&sys);
        if active != vt {
            vt = active;
            let _ = writeln!(line, "{} VT {} in front", now(), active.map_or("?".to_owned(), |vt| vt.to_string()));
        }
        if !line.is_empty() {
            port.write_all(line.as_bytes())?;
        }
        looked = Instant::now();
        thread::sleep(LOOK_EVERY);
    }
}

/// `1280x800, framebuffer 42 by mlem-vm-probes`, or `off`.
fn describe(sys: &OwnedFd, card: &Card, shown: Shown) -> String {
    let mode = shown.mode.map_or("off".to_owned(), |(w, h)| format!("{w}x{h}"));
    let Some(framebuffer) = shown.framebuffer else { return format!("{mode}, no framebuffer") };
    let id = u32::from(framebuffer);
    let minor = card.name.trim_start_matches("card");
    let list = read_at(sys, &format!("kernel/debug/dri/{minor}/framebuffer")).unwrap_or_default();
    let painter = find_painter(&list, id).unwrap_or("?");
    format!("{mode}, framebuffer {id} by {painter}")
}

/// Finds it in the kernel's list: `framebuffer[40]:`, and below it,
/// indented, `allocated by = mango`.
fn find_painter(list: &str, framebuffer: u32) -> Option<&str> {
    let (_, entry) = list.split_once(&format!("framebuffer[{framebuffer}]:"))?;
    let entry = entry.split("framebuffer[").next()?;
    entry.lines().find_map(|line| line.trim().strip_prefix("allocated by = "))
}

/// The cards in `dev/dri` that are not watched yet.
fn find_cards(dev: &OwnedFd, known: &[Card]) -> io::Result<Vec<Card>> {
    let Ok(dri) = open_dir(Some(dev), "dri") else { return Ok(Vec::new()) };
    let mut found = Vec::new();
    for entry in Dir::read_from(&dri)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if !name.starts_with("card") || known.iter().any(|card| card.name == name) {
            continue;
        }
        let Ok(fd) = openat(&dri, name.as_str(), OFlags::RDWR | OFlags::CLOEXEC, Mode::empty()) else { continue };
        let mut card = Card { name, file: File::from(fd), driver: String::new(), crtcs: Vec::new() };
        // Whoever opens a card first becomes its master, and nobody else could draw.
        let _ = drm::Device::release_master_lock(&card);
        card.driver =
            drm::Device::get_driver(&card).map_or("?".to_owned(), |d| d.name().to_string_lossy().into_owned());
        card.crtcs = card.resource_handles().map(|handles| handles.crtcs().to_vec()).unwrap_or_default();
        found.push(card);
    }
    Ok(found)
}

/// The port that is `target/vm/…/monitor.log` on the host: the `vport`
/// whose name in sysfs is `mlem.monitor`.
fn open_port(dev: &OwnedFd, sys: &OwnedFd) -> io::Result<File> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(ports) = open_dir(Some(sys), "class/virtio-ports") {
            for entry in Dir::read_from(&ports)? {
                let port = entry?.file_name().to_string_lossy().into_owned();
                if read_at(sys, &format!("class/virtio-ports/{port}/name"))
                    .is_ok_and(|name| name.trim() == "mlem.monitor")
                {
                    let fd = openat(dev, port.as_str(), OFlags::WRONLY | OFlags::CLOEXEC, Mode::empty())?;
                    return Ok(File::from(fd));
                }
            }
        }
        if Instant::now() > deadline {
            return Err(io::Error::new(io::ErrorKind::NotFound, "the VM has no port mlem.monitor"));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn active_vt(sys: &OwnedFd) -> Option<u32> {
    read_at(sys, "class/tty/tty0/active").ok()?.trim().strip_prefix("tty")?.parse().ok()
}

fn open_dir(at: Option<&OwnedFd>, path: &str) -> io::Result<OwnedFd> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    Ok(match at {
        Some(at) => openat(at, path, flags, Mode::empty())?,
        None => openat(rustix::fs::CWD, path, flags, Mode::empty())?,
    })
}

fn read_at(dir: &OwnedFd, path: &str) -> io::Result<String> {
    let mut text = String::new();
    File::from(openat(dir, path, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty())?).read_to_string(&mut text)?;
    Ok(text)
}

/// Seconds since the kernel started, as in its log.
fn now() -> String {
    let time = clock_gettime(ClockId::Monotonic);
    format!("{:>6}.{:06}", time.tv_sec, time.tv_nsec / 1000)
}

/// Before everybody else, so that it never waits for a processor.
fn realtime() -> io::Result<()> {
    let param = libc::sched_param { sched_priority: 50 };
    // SAFETY: `param` is a valid sched_param that lives across the call.
    if unsafe { libc::sched_setscheduler(0, libc::SCHED_FIFO, &param) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "framebuffer[41]:\n\tallocated by = mlemd\n\trefcount=2\n\tformat=XR24\n\
                        framebuffer[4]:\n\trefcount=1\n\
                        framebuffer[38]:\n\tallocated by = kworker/0:2\n\trefcount=1\n";

    #[test]
    fn the_kernel_says_who_has_drawn_it() {
        assert_eq!(find_painter(LIST, 41), Some("mlemd"));
        assert_eq!(find_painter(LIST, 38), Some("kworker/0:2"));
        assert_eq!(find_painter(LIST, 4), None, "that is the next one's");
        assert_eq!(find_painter(LIST, 1), None);
    }
}
