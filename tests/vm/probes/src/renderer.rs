//! Question 8, in the VM: how long a renderer takes from its start to its
//! first frame on the screen, when it is started from the initramfs.
//!
//! The probe stands in for `mlemd`: it takes the card, starts the prototype
//! (`tests/vm/first-frame`) with the output's size and a file in `/run`,
//! and shows what the prototype drew there, as `mlemd` copies a frame from
//! the renderer's memory file (docs/design/rendering.md, "Drawing a frame").

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::card;
use crate::port::Port;

const RENDERER: &str = "/usr/lib/mlem-vm/mlem-vm-first-frame";
const FRAME: &str = "/run/mlem-vm-frame";

pub fn run(port: &Port) -> Result<()> {
    let size = fs::metadata(RENDERER).map(|meta| meta.len()).unwrap_or(0);
    port.say(&format!("fact renderer: {} kB", size / 1024));
    let path = card::real_or_simple(Duration::from_secs(5))?;
    let (width, height) = card::output_size(&path)?;
    port.say(&format!("fact output: {} at {width}x{height}", path.display()));

    let start = Instant::now();
    let out = Command::new(RENDERER)
        .args([width.to_string(), height.to_string(), FRAME.to_owned()])
        .output()
        .context("starting the renderer")?;
    let drawn = start.elapsed();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        port.say(line);
    }
    if !out.status.success() {
        port.say(&format!("fact renderer: {}, {}", out.status, String::from_utf8_lossy(&out.stderr).trim()));
        return Ok(());
    }
    port.say(&format!("fact frame drawn: {:.1} ms after the renderer was started", ms(drawn)));

    let out = Command::new(std::env::current_exe()?)
        .arg("paint")
        .arg(&path)
        .arg(format!("@{FRAME}"))
        .output()
        .context("starting the painter")?;
    let shown = start.elapsed();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        port.say(line);
    }
    port.say(&format!("fact frame shown: {:.1} ms after the renderer was started", ms(shown)));
    let _ = fs::remove_file(Path::new(FRAME));
    port.step("shown")
}

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}
