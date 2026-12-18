//! What the VM writes to a port, line by line, with the moment xtask read
//! each line: the camera's clock, so that a line can be put beside a frame.

use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

#[derive(Debug, Default)]
struct Said {
    lines: Vec<(Duration, String)>,
    ended: bool,
}

/// The lines of one port, read by a thread of their own, and also written
/// to a log.
#[derive(Debug, Clone)]
pub struct Lines {
    said: Arc<(Mutex<Said>, Condvar)>,
    stream: Arc<UnixStream>,
}

impl Lines {
    /// Reads from `stream` until the VM closes it. Times are from `start`.
    pub fn read(stream: UnixStream, start: Instant, log: &Path) -> Result<Self> {
        let mut log = File::create(log).with_context(|| format!("creating {}", log.display()))?;
        let said = Arc::new((Mutex::new(Said::default()), Condvar::new()));
        let stream = Arc::new(stream);
        let (theirs, reader) = (said.clone(), BufReader::new(stream.try_clone()?));
        thread::spawn(move || {
            for line in reader.split(b'\n') {
                let Ok(line) = line else { break };
                let at = start.elapsed();
                // The firmware's lines end with \r\n.
                let line = String::from_utf8_lossy(&line).trim_end_matches('\r').to_owned();
                let _ = writeln!(log, "{:>9.3} {line}", at.as_secs_f64());
                lock(&theirs.0).lines.push((at, line));
                theirs.1.notify_all();
            }
            lock(&theirs.0).ended = true;
            theirs.1.notify_all();
        });
        Ok(Self { said, stream })
    }

    /// Waits for the first line, from the `from`th on, that `wanted` returns
    /// something for. None if the VM ends it or the time runs out.
    pub fn wait_for<T>(
        &self,
        from: usize,
        timeout: Duration,
        wanted: impl Fn(&str) -> Option<T>,
    ) -> Option<(usize, Duration, T)> {
        let deadline = Instant::now() + timeout;
        let mut said = lock(&self.said.0);
        let mut next = from;
        loop {
            while next < said.lines.len() {
                let (at, line) = &said.lines[next];
                if let Some(found) = wanted(line) {
                    return Some((next, *at, found));
                }
                next += 1;
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            if said.ended {
                return None;
            }
            said = self.said.1.wait_timeout(said, left).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// Every line so far.
    pub fn all(&self) -> Vec<(Duration, String)> {
        lock(&self.said.0).lines.clone()
    }

    /// Sends a line to the VM.
    pub fn send(&self, line: &str) -> Result<()> {
        (&*self.stream).write_all(format!("{line}\n").as_bytes()).context("writing to the VM's port")
    }
}

fn lock(said: &Mutex<Said>) -> MutexGuard<'_, Said> {
    said.lock().unwrap_or_else(PoisonError::into_inner)
}
