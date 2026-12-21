//! The agent of `cargo xtask test` in the test VM (docs/development/testing.md,
//! "Scenarios").
//!
//! `mlem-vm-scenario.service` starts it early in the initramfs when the
//! command line names a scenario (`mlem.vm.scenario=NAME`). It follows PID 1
//! into the real root, and talks to xtask through the VM's port
//! `mlem.probe`, a line at a time. What xtask cannot see from outside, it
//! says:
//!
//! ```text
//! clock SECONDS             CLOCK_MONOTONIC when it started
//! asked FILE MESSAGE        a password request appeared
//! file FILE HEX             its bytes, for tests/recordings
//! gone FILE                 it went
//! real-root                 PID 1 is in the real root, and so is the agent
//! mlemd PID                 after kill-mlemd, stop-mlemd and find-mlemd
//! renderer PID              after kill-renderer and stop-renderer
//! memory PRIVATE RSS        after mlemd-memory: its private memory and its RSS, in kB
//! leds NAME caps_lock=B num_lock=B   after leds, for each keyboard
//! show KEY=VALUE            after show-mlem or show UNIT, one line for each property
//! shown                     the end of those
//! answer TEXT               what an agent answered to ask
//! ran ID STATUS HEX         after run or mlem: the exit status, and what was printed
//! vt N text|graphics        after vt: the VT in front, and its mode
//! quit-released             after release-quit
//! loaded MODULE             after modprobe MODULE
//! cat PATH HEX              after cat PATH: the file's bytes
//! record HEX                after watch-record, when /run/mlem/handoff.toml
//!                           appears: its bytes
//! record-file NAME SIZE     then each file beside it, with its size
//! record-gone               when it goes again
//! stalled NAME PID MS       after stall: NAME was stopped for MS ms, and goes on
//! log LINE                  after journal or mlem-log, one for each line of the
//!                           boot's journal, or of mlem.service's
//! logged                    the end of those
//! sent HEX                  after send: what Plymouth's socket answered
//! systemctl ARGUMENTS       after systemctl: it has been started
//! error TEXT                a command failed
//! ```
//!
//! and does what xtask says: `kill-mlemd`, `stop-mlemd`, `find-mlemd`,
//! `kill-renderer`, `stop-renderer`, `mlemd-memory`,
//! `leds`, `show-mlem`, `show UNIT`, `ask ID`, `journal`, `mlem-log`, `vt`,
//! `release-quit` (plymouth-quit.service may go on: the VM's generator holds
//! it until then), `run ID ARGUMENTS`, with the arguments of `plymouth`
//! after tabs, `mlem ID ARGUMENTS`, the same with the run's `mlem` (from M6
//! on, for `mlem try`), `modprobe MODULE`, `cat PATH`, `watch-record`, and
//! `stall WHEN NAME MS`: when a process WHEN starts (`now` for at once),
//! stop the process NAME for MS milliseconds (docs/development/testing.md,
//! `stall`); from M5 on, `send HEX`, which writes the bytes to Plymouth's
//! socket as one packet, as systemd does, and `systemctl ARGUMENTS`, for
//! `reboot` and `poweroff`, which does not wait. It is static, so that it goes on after the switch to the real
//! root, when the initramfs's libraries are gone.

mod port;

/// The run's `mlem`, which the VM shares (tests/vm/etc/systemd/system-generators/mlem-vm).
const MLEM: &str = "/share/mlem/mlem";

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::linux::net::SocketAddrExt;
use std::process::{Command, ExitCode};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use rustix::fs::{AtFlags, Mode, OFlags};
use rustix::process::{Pid, Signal};

use crate::port::Port;

const ASK_PASSWORD: &str = "/run/systemd/ask-password";

fn main() -> ExitCode {
    let port = match Port::open() {
        Ok(port) => port,
        Err(e) => {
            eprintln!("mlem-vm-scenario: {e:#}");
            return ExitCode::FAILURE;
        }
    };
    let clock = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    port.say(&format!("clock {}.{:09}", clock.tv_sec, clock.tv_nsec));
    let requests = port.clone();
    thread::spawn(move || watch_requests(&requests));
    let root = port.clone();
    thread::spawn(move || {
        if let Err(e) = follow_pid_1(&root) {
            root.say(&format!("error following PID 1: {e:#}"));
        }
    });
    loop {
        let Some(command) = port.next_line() else {
            // xtask has gone: nothing more to do, but stay for systemd.
            thread::sleep(Duration::from_secs(3600));
            continue;
        };
        if let Err(e) = obey(&port, &command) {
            port.say(&format!("error {command}: {e:#}"));
        }
    }
}

fn obey(port: &Port, command: &str) -> Result<()> {
    match command.split_once(' ').unwrap_or((command, "")) {
        ("kill-mlemd", _) => signal_mlemd(port, Signal::KILL),
        ("stop-mlemd", _) => signal_mlemd(port, Signal::STOP),
        ("kill-renderer", _) => signal_renderer(port, Signal::KILL),
        ("stop-renderer", _) => signal_renderer(port, Signal::STOP),
        ("find-mlemd", _) => {
            port.say(&format!("mlemd {}", find_mlemd()?));
            Ok(())
        }
        ("leds", _) => leds(port),
        ("mlemd-memory", _) => {
            let rollup = fs::read_to_string(format!("/proc/{}/smaps_rollup", find_mlemd()?))?;
            let kb = |key: &str| -> u64 {
                rollup
                    .lines()
                    .find_map(|line| line.strip_prefix(key)?.trim().strip_suffix("kB")?.trim().parse().ok())
                    .unwrap_or(0)
            };
            let private = kb("Private_Clean:") + kb("Private_Dirty:");
            port.say(&format!("memory {private} {}", kb("Rss:")));
            Ok(())
        }
        (command @ ("show-mlem" | "show"), unit) => {
            let unit = if command == "show-mlem" { "mlem.service" } else { unit };
            let out = Command::new("systemctl")
                .args(["show", unit, "--property=ActiveState,SubState,MainPID,Result,FragmentPath"])
                .output()
                .context("running systemctl")?;
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                port.say(&format!("show {line}"));
            }
            port.say("shown");
            Ok(())
        }
        ("ask", id) => {
            let (port, id) = (port.clone(), id.to_owned());
            // It waits for an agent's answer; the agent goes on meanwhile.
            thread::spawn(move || {
                let out = Command::new("systemd-ask-password")
                    .args(["--no-tty", "--timeout=120", &format!("--id={id}"), "A question from the real root:"])
                    .output();
                match out {
                    Ok(out) if out.status.success() => {
                        port.say(&format!("answer {}", String::from_utf8_lossy(&out.stdout).trim_end()));
                    }
                    Ok(out) => port.say(&format!("error ask: {}", String::from_utf8_lossy(&out.stderr).trim())),
                    Err(e) => port.say(&format!("error ask: {e}")),
                }
            });
            Ok(())
        }
        (command @ ("journal" | "mlem-log"), _) => {
            // journalctl is in the initramfs too: this works on either side,
            // and the port is there before /out is mounted.
            let mut journalctl = Command::new("journalctl");
            journalctl.args(["--boot", "--output=short-monotonic", "--no-pager"]);
            if command == "mlem-log" {
                journalctl.arg("--unit=mlem.service");
            }
            let out = journalctl.output().context("running journalctl")?;
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                port.say(&format!("log {line}"));
            }
            port.say("logged");
            Ok(())
        }
        (command @ ("run" | "mlem"), rest) => {
            let mut words = rest.split('\t');
            let id = words.next().unwrap_or_default().to_owned();
            let arguments: Vec<String> = words.map(str::to_owned).collect();
            let port = port.clone();
            let program = if command == "run" { "plymouth" } else { MLEM };
            // `ask-for-password` waits for keys, `--wait` for the end, and
            // `mlem try` for its boot to be played.
            thread::spawn(move || match Command::new(program).args(&arguments).output() {
                Ok(out) => {
                    let printed: Vec<u8> = out.stdout.iter().chain(&out.stderr).copied().collect();
                    let hex = hex(&printed);
                    let status = out.status.code().unwrap_or(-1);
                    port.say(&format!("ran {id} {status} {hex}"));
                }
                Err(e) => port.say(&format!("error run {id}: {e}")),
            });
            Ok(())
        }
        ("release-quit", _) => {
            fs::create_dir_all("/run/mlem-vm")?;
            fs::write("/run/mlem-vm/quit", "")?;
            port.say("quit-released");
            Ok(())
        }
        ("vt", _) => {
            let (number, graphics) = vt_in_front()?;
            port.say(&format!("vt {number} {}", if graphics { "graphics" } else { "text" }));
            Ok(())
        }
        ("modprobe", module) => {
            let status = Command::new("modprobe").arg(module).status().context("running modprobe")?;
            if !status.success() {
                bail!("modprobe {module} failed ({status})");
            }
            port.say(&format!("loaded {module}"));
            Ok(())
        }
        ("cat", path) => {
            let bytes = fs::read(path).with_context(|| format!("reading {path}"))?;
            port.say(&format!("cat {path} {}", hex(&bytes)));
            Ok(())
        }
        ("watch-record", _) => {
            let port = port.clone();
            thread::spawn(move || watch_record(&port));
            Ok(())
        }
        ("stall", rest) => {
            let mut words = rest.split(' ');
            let (Some(when), Some(name), Some(ms)) = (words.next(), words.next(), words.next()) else {
                bail!("stall WHEN NAME MS");
            };
            let ms: u64 = ms.parse().context("MS")?;
            let (port, when, name) = (port.clone(), when.to_owned(), name.to_owned());
            thread::spawn(move || {
                if let Err(e) = stall(&port, &when, &name, ms) {
                    port.say(&format!("error stall: {e:#}"));
                }
            });
            Ok(())
        }
        ("send", bytes) => {
            let bytes = from_hex(bytes);
            let address = std::os::unix::net::SocketAddr::from_abstract_name(b"/org/freedesktop/plymouthd")?;
            let mut stream =
                std::os::unix::net::UnixStream::connect_addr(&address).context("connecting to Plymouth's socket")?;
            stream.write_all(&bytes)?;
            stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            // An answer to each request: ACK, or NAK, one byte each.
            let mut answer = vec![0; 64];
            let read = stream.read(&mut answer).unwrap_or(0);
            port.say(&format!("sent {}", hex(&answer[..read])));
            Ok(())
        }
        ("systemctl", arguments) => {
            // `reboot` does not come back: the agent's end is near.
            Command::new("systemctl").args(arguments.split(' ')).spawn().context("running systemctl")?;
            port.say(&format!("systemctl {arguments}"));
            Ok(())
        }
        _ => bail!("no such command"),
    }
}

fn from_hex(hex: &str) -> Vec<u8> {
    (0..hex.len()).step_by(2).filter_map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok()).collect()
}

/// The VT in front (`VT_GETSTATE`), and whether it is in graphics mode (`KDGETMODE`).
fn vt_in_front() -> Result<(u16, bool)> {
    #[repr(C)]
    struct VtStat {
        active: u16,
        signal: u16,
        state: u16,
    }
    const VT_GETSTATE: libc::c_ulong = 0x5603;
    const KDGETMODE: libc::c_ulong = 0x4B3B;
    let tty0 = File::open("/dev/tty0").context("opening /dev/tty0")?;
    let mut state = VtStat { active: 0, signal: 0, state: 0 };
    // SAFETY: VT_GETSTATE writes one `struct vt_stat`, whose layout `VtStat` has.
    if unsafe { libc::ioctl(tty0.as_raw_fd(), VT_GETSTATE, &raw mut state) } < 0 {
        bail!("VT_GETSTATE: {}", std::io::Error::last_os_error());
    }
    let tty = File::open(format!("/dev/tty{}", state.active))?;
    let mut mode: libc::c_int = 0;
    // SAFETY: KDGETMODE writes one int.
    if unsafe { libc::ioctl(tty.as_raw_fd(), KDGETMODE, &raw mut mode) } < 0 {
        bail!("KDGETMODE: {}", std::io::Error::last_os_error());
    }
    // KD_TEXT is 0, KD_GRAPHICS 1.
    Ok((state.active, mode != 0))
}

fn signal_mlemd(port: &Port, signal: Signal) -> Result<()> {
    let pid = find_mlemd()?;
    rustix::process::kill_process(Pid::from_raw(pid).context("PID 0")?, signal)?;
    port.say(&format!("mlemd {pid}"));
    Ok(())
}

fn signal_renderer(port: &Port, signal: Signal) -> Result<()> {
    let pid = find("mlem-renderer").context("no process @mlem-renderer")?;
    rustix::process::kill_process(Pid::from_raw(pid).context("PID 0")?, signal)?;
    port.say(&format!("renderer {pid}"));
    Ok(())
}

/// The process whose `argv[0]` is `@mlemd`.
fn find_mlemd() -> Result<i32> {
    find("mlemd").context("no process @mlemd")
}

/// A process whose `argv[0]` is NAME, `@NAME`, or a path that ends in `/NAME`.
fn find(name: &str) -> Option<i32> {
    for entry in fs::read_dir("/proc").ok()?.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else { continue };
        let cmdline = fs::read(entry.path().join("cmdline")).unwrap_or_default();
        let first = cmdline.split(|byte| *byte == 0).next().unwrap_or_default();
        let first = String::from_utf8_lossy(first);
        let base = first.rsplit('/').next().unwrap_or_default();
        if base == name || first.strip_prefix('@') == Some(name) {
            return Some(pid);
        }
    }
    None
}

/// When WHEN starts, NAME is stopped for MS milliseconds, then goes on.
/// Both are looked for every millisecond, for up to two minutes.
fn stall(port: &Port, when: &str, name: &str, ms: u64) -> Result<()> {
    let wait_for = |name: &str| -> Result<i32> {
        for _ in 0..120_000 {
            if let Some(pid) = find(name) {
                return Ok(pid);
            }
            thread::sleep(Duration::from_millis(1));
        }
        bail!("no process {name} in two minutes")
    };
    if when != "now" {
        wait_for(when)?;
    }
    let pid = wait_for(name)?;
    let process = Pid::from_raw(pid).context("PID 0")?;
    rustix::process::kill_process(process, Signal::STOP)?;
    thread::sleep(Duration::from_millis(ms));
    rustix::process::kill_process(process, Signal::CONT)?;
    port.say(&format!("stalled {name} {pid} {ms}"));
    Ok(())
}

/// Says what `/run/mlem` holds while the handoff record is there, looking
/// every 2 ms: mlemd writes it at `deactivate`, and deletes it at `quit`.
fn watch_record(port: &Port) {
    const RECORD: &str = "/run/mlem/handoff.toml";
    loop {
        // After the switch to the real root, /run is the same: systemd moves it.
        if let Ok(bytes) = fs::read(RECORD) {
            port.say(&format!("record {}", hex(&bytes)));
            for entry in fs::read_dir("/run/mlem").into_iter().flatten().flatten() {
                let size = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
                port.say(&format!("record-file {} {size}", entry.file_name().to_string_lossy()));
            }
            while fs::metadata(RECORD).is_ok() {
                thread::sleep(Duration::from_millis(2));
            }
            port.say("record-gone");
            return;
        }
        thread::sleep(Duration::from_millis(2));
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The lights of every keyboard, as the kernel has them (`EVIOCGLED`).
fn leds(port: &Port) -> Result<()> {
    for entry in fs::read_dir("/dev/input")?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("event") {
            continue;
        }
        let Ok(device) = File::open(entry.path()) else { continue };
        let mut bits = [0u8; 8];
        // _IOC(_IOC_READ, 'E', 0x19, 8): EVIOCGLED(8).
        const EVIOCGLED: libc::c_ulong = (2 << 30) | (8 << 16) | (0x45 << 8) | 0x19;
        // SAFETY: EVIOCGLED(8) writes at most 8 bytes, which `bits` has.
        let result = unsafe { libc::ioctl(device.as_raw_fd(), EVIOCGLED, bits.as_mut_ptr()) };
        if result < 0 {
            continue;
        }
        // LED_NUML 0, LED_CAPSL 1.
        let (num, caps) = (bits[0] & 1 != 0, bits[0] & 2 != 0);
        port.say(&format!("leds {name} caps_lock={} num_lock={}", u8::from(caps), u8::from(num)));
    }
    Ok(())
}

/// Says which requests come and go, every 20 ms.
fn watch_requests(port: &Port) {
    let mut known = BTreeSet::new();
    loop {
        if let Ok(entries) = fs::read_dir(ASK_PASSWORD) {
            let mut now = BTreeSet::new();
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !name.starts_with("ask.") {
                    continue;
                }
                if !known.contains(&name) {
                    let bytes = fs::read(entry.path()).unwrap_or_default();
                    let text = String::from_utf8_lossy(&bytes);
                    let message = text.lines().find_map(|line| line.strip_prefix("Message=")).unwrap_or("");
                    port.say(&format!("asked {name} {message}"));
                    port.say(&format!("file {name} {}", hex(&bytes)));
                }
                now.insert(name);
            }
            for gone in known.difference(&now) {
                port.say(&format!("gone {gone}"));
            }
            known = now;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Waits for PID 1 to switch to the real root, and goes there too, as the
/// probe of M0 did: the agent's own root is the initramfs, which systemd
/// empties.
fn follow_pid_1(port: &Port) -> Result<()> {
    let proc = File::open("/proc").context("opening /proc")?;
    while rustix::fs::statat(&proc, "1/root/etc/initrd-release", AtFlags::empty()).is_ok() {
        thread::sleep(Duration::from_millis(50));
    }
    // Long enough for systemd to have moved /run, /proc and the others there.
    thread::sleep(Duration::from_millis(200));
    let real = rustix::fs::openat(&proc, "1/root", OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?;
    rustix::process::fchdir(&real).context("going to the real root")?;
    std::os::unix::fs::chroot(".").context("making the real root this process's")?;
    std::env::set_current_dir("/")?;
    port.say("real-root");
    Ok(())
}
