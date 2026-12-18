//! The VM's port `mlem.probe`, which is a socket of xtask's on the host.

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

#[derive(Debug, Clone)]
pub struct Port {
    writer: Arc<Mutex<File>>,
    lines: Arc<Mutex<mpsc::Receiver<String>>>,
}

impl Port {
    /// The `vport` whose name in sysfs is `mlem.probe`. It is opened once,
    /// and kept across the switch to the real root.
    pub fn open() -> Result<Self> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let path = loop {
            let found = fs::read_dir("/sys/class/virtio-ports").into_iter().flatten().flatten().find(|entry| {
                fs::read_to_string(entry.path().join("name")).is_ok_and(|name| name.trim() == "mlem.probe")
            });
            if let Some(entry) = found {
                break format!("/dev/{}", entry.file_name().to_string_lossy());
            }
            if Instant::now() > deadline {
                bail!("the VM has no port mlem.probe");
            }
            thread::sleep(Duration::from_millis(10));
        };
        let file = OpenOptions::new().read(true).write(true).open(&path).with_context(|| format!("opening {path}"))?;
        let reader = BufReader::new(file.try_clone()?);
        let (sender, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in reader.lines() {
                let Ok(line) = line else { break };
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self { writer: Arc::new(Mutex::new(file)), lines: Arc::new(Mutex::new(lines)) })
    }

    /// Sends a line to xtask. A port nobody reads is not this probe's
    /// problem: the line is lost.
    pub fn say(&self, line: &str) {
        let mut writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        let _ = writer.write_all(format!("{line}\n").as_bytes());
    }

    /// Says `step NAME`, and waits for xtask's `go`: it has looked at the
    /// screen meanwhile.
    pub fn step(&self, name: &str) -> Result<()> {
        self.say(&format!("step {name}"));
        let lines = self.lines.lock().unwrap_or_else(|e| e.into_inner());
        match lines.recv_timeout(Duration::from_secs(20)) {
            Ok(line) if line == "go" => Ok(()),
            Ok(line) => bail!("xtask said {line:?} instead of go"),
            Err(_) => bail!("xtask did not say go after step {name}"),
        }
    }
}
