//! Question 7: does Alt+SysRq still reach the kernel while the keyboards
//! are grabbed (`EVIOCGRAB`), as `mlemd` will grab them?
//!
//! Every SysRq function is allowed for the probe, so that the grab is the
//! only difference. xtask presses Alt+SysRq+H through QMP once before the
//! grab and once during it, and the kernel's log says whether it saw them.

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::os::unix::fs::OpenOptionsExt;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::port::Port;

/// `KEY_SYSRQ` in linux/input-event-codes.h.
const KEY_SYSRQ: u16 = 99;

pub fn run(port: &Port) -> Result<()> {
    fs::write("/proc/sys/kernel/sysrq", "1").context("allowing every SysRq function")?;
    let keyboards = keyboards()?;
    let names: Vec<&str> = keyboards.iter().map(|(_, name)| name.as_str()).collect();
    port.say(&format!("fact keyboards: {}", names.join(", ")));
    let mut log = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open("/dev/kmsg")?;
    log.seek(SeekFrom::End(0))?;

    port.step("ungrabbed")?;
    port.say(&format!("fact without a grab: {}", sysrq_seen(&mut log)?));

    let mut grabbed = Vec::new();
    for (path, _) in &keyboards {
        let device = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path)?;
        const GRAB: rustix::ioctl::Opcode = rustix::ioctl::opcode::write::<libc::c_int>(b'E', 0x90);
        // SAFETY: EVIOCGRAB takes its argument as a value, not a pointer.
        let grab = unsafe { rustix::ioctl::IntegerSetter::<GRAB>::new_usize(1) };
        // SAFETY: the device is an evdev device, for which EVIOCGRAB is defined.
        unsafe { rustix::ioctl::ioctl(&device, grab) }.with_context(|| format!("grabbing {path}"))?;
        grabbed.push(device);
    }
    port.step("grabbed")?;
    port.say(&format!("fact with a grab: {}", sysrq_seen(&mut log)?));
    let presses: usize = grabbed.iter_mut().map(sysrq_presses).sum();
    port.say(&format!("fact the grabbing process read SysRq pressed {presses} times"));
    Ok(())
}

/// The event devices that are keyboards, with their names. Waits for the
/// VM's virtio keyboard, which is where QMP's keys go once its driver runs.
fn keyboards() -> Result<Vec<(String, String)>> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let mut found = Vec::new();
        for entry in fs::read_dir("/sys/class/input")?.flatten() {
            let event = entry.file_name().to_string_lossy().into_owned();
            if !event.starts_with("event") {
                continue;
            }
            let name = fs::read_to_string(entry.path().join("device/name")).unwrap_or_default().trim().to_owned();
            if name.to_lowercase().contains("keyboard") {
                found.push((format!("/dev/input/{event}"), name));
            }
        }
        if found.iter().any(|(_, name)| name.contains("Virtio Keyboard")) {
            return Ok(found);
        }
        if Instant::now() > deadline {
            bail!("no virtio keyboard within 10 s; there are {found:?}");
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// What the kernel's log has said about SysRq since the last call.
fn sysrq_seen(log: &mut File) -> Result<String> {
    let mut said = Vec::new();
    let mut record = [0; 8192];
    loop {
        match log.read(&mut record) {
            Ok(0) => break,
            Ok(len) => {
                let text = String::from_utf8_lossy(&record[..len]);
                if let Some((_, message)) = text.split_once(';')
                    && message.contains("sysrq")
                {
                    said.push(message.lines().next().unwrap_or_default().chars().take(60).collect::<String>());
                }
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => break,
            // A record that was overwritten before it was read.
            Err(e) if e.raw_os_error() == Some(libc::EPIPE) => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(if said.is_empty() {
        "the kernel said nothing about SysRq".to_owned()
    } else {
        format!("the kernel said {said:?}")
    })
}

/// How often SysRq went down in the events waiting on a grabbed device.
fn sysrq_presses(device: &mut File) -> usize {
    let mut events = [0u8; 24 * 64];
    let mut count = 0;
    while let Ok(len) = device.read(&mut events) {
        if len == 0 {
            break;
        }
        // struct input_event on 64 bits: a timeval, then type, code and value.
        for event in events[..len].as_chunks::<24>().0 {
            let kind = u16::from_ne_bytes([event[16], event[17]]);
            let code = u16::from_ne_bytes([event[18], event[19]]);
            let value = i32::from_ne_bytes([event[20], event[21], event[22], event[23]]);
            if kind == 1 && code == KEY_SYSRQ && value == 1 {
                count += 1;
            }
        }
    }
    count
}
