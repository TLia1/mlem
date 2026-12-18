//! Questions 2 to 4: a commit without a mode-set on `simpledrm` and on the
//! real driver, whether the real driver keeps the picture when it takes
//! over from `simpledrm`, and whether `CLOSEFB` keeps a picture after its
//! process has exited.
//!
//! The command line keeps the real driver from loading by itself
//! (`modprobe.blacklist=`) and names it (`mlem.vm.driver=`). The probe draws
//! magenta on `simpledrm` and exits, loads the driver, then draws cyan on
//! it and exits. At each step xtask looks at the screen.

use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::card::{self, Card};
use crate::port::Port;

const MAGENTA: &str = "ff00ff";
const CYAN: &str = "00ffff";

pub fn run(port: &Port) -> Result<()> {
    let cmdline = fs::read_to_string("/proc/cmdline")?;
    let driver = cmdline
        .split_whitespace()
        .find_map(|arg| arg.strip_prefix("mlem.vm.driver="))
        .context("no mlem.vm.driver= on the command line")?
        .to_owned();
    let simple = card::wait_for("simpledrm", Duration::from_secs(10))?;
    port.say(&format!("fact simpledrm before: {}", Card::open(&simple)?.describe()));
    port.step("before")?;
    paint(port, &simple, MAGENTA)?;
    port.say(&format!("fact simpledrm after its painter left: {}", Card::open(&simple)?.describe()));
    port.step("simpledrm-left")?;

    port.say(&format!("fact loading {driver}"));
    let status = Command::new("modprobe").arg(&driver).status().context("running modprobe")?;
    if !status.success() {
        bail!("modprobe {driver} failed ({status})");
    }
    let real = card::wait_for(&driver, Duration::from_secs(10))?;
    port.say(&format!("fact {driver} at once: {}", Card::open(&real)?.describe()));
    // Whatever the driver does to the screen, it has done it by then.
    thread::sleep(Duration::from_secs(2));
    port.say(&format!("fact {driver} 2 s later: {}", Card::open(&real)?.describe()));
    for line in console_log() {
        port.say(&format!("fact kernel log: {line}"));
    }
    port.step("driver-loaded")?;
    paint(port, &real, CYAN)?;
    port.say(&format!("fact {driver} after its painter left: {}", Card::open(&real)?.describe()));
    port.step("real-left")
}

/// What the kernel's log says about the framebuffer console, with the
/// kernel's time: whether `fbcon` has taken the screen over, and when.
fn console_log() -> Vec<String> {
    let Ok(mut log) = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open("/dev/kmsg") else {
        return vec!["cannot be read".to_owned()];
    };
    let mut lines = Vec::new();
    let mut record = [0; 8192];
    // One record a read, until there are no more.
    while let Ok(length) = log.read(&mut record) {
        let text = String::from_utf8_lossy(&record[..length]);
        let Some((head, message)) = text.split_once(';') else { continue };
        let message = message.lines().next().unwrap_or_default();
        let wanted = ["Console:", "fbcon", "frame buffer", "fb0", "fb1"];
        if wanted.iter().any(|word| message.contains(word)) {
            let micros: u64 = head.split(',').nth(2).and_then(|time| time.parse().ok()).unwrap_or(0);
            lines.push(format!("{:.3} {message}", micros as f64 / 1e6));
        }
    }
    lines
}

/// Draws in a process of its own, which leaves with CLOSEFB and exits.
fn paint(port: &Port, card: &Path, colour: &str) -> Result<()> {
    let out = Command::new(std::env::current_exe()?)
        .arg("paint")
        .arg(card)
        .arg(colour)
        .output()
        .context("starting the painter")?;
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        port.say(line);
    }
    port.say(&format!("fact painter: exited ({})", out.status));
    Ok(())
}
