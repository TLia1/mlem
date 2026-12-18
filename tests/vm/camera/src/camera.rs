//! The thread that looks at the screen every 20 ms.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::film::{Film, Frame};
use crate::picture::Picture;
use crate::qmp::Qmp;

const LOOK_EVERY: Duration = Duration::from_millis(20);

/// Films the screen for as long as it lives.
#[derive(Debug)]
pub struct Camera {
    film: Arc<Mutex<Film>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// Why it stopped looking before it was told to, if it did.
    failure: Arc<Mutex<Option<String>>>,
}

impl Camera {
    /// Begins to look. Times in the film are from `start`. QEMU writes each
    /// picture to a file, in memory when it can (`XDG_RUNTIME_DIR`, `/dev/shm`),
    /// otherwise in `scratch`.
    pub fn start(qmp: Arc<Mutex<Qmp>>, start: Instant, scratch: &Path) -> Result<Self> {
        let dir = ["XDG_RUNTIME_DIR"]
            .iter()
            .filter_map(std::env::var_os)
            .map(PathBuf::from)
            .chain([PathBuf::from("/dev/shm")])
            .find(|dir| dir.is_dir())
            .unwrap_or_else(|| scratch.to_owned());
        let file = dir.join(format!("mlem-camera-{}.ppm", std::process::id()));
        let (film, stop, failure) = (Arc::default(), Arc::new(AtomicBool::new(false)), Arc::default());
        let (theirs, until, why) = (Arc::clone(&film), Arc::clone(&stop), Arc::clone(&failure));
        let thread = thread::spawn(move || {
            if let Err(e) = film_until(&qmp, start, &file, &theirs, &until) {
                *lock(&why) = Some(format!("{e:#}"));
            }
            let _ = fs::remove_file(&file);
        });
        Ok(Self { film, stop, thread: Some(thread), failure })
    }

    /// The picture on screen now, and when it came.
    pub fn now(&self) -> Option<(Frame, Arc<Picture>)> {
        let film = lock(&self.film);
        film.frames().last().map(|frame| (*frame, film.picture(frame).clone()))
    }

    /// What it has seen so far.
    pub fn film(&self) -> Film {
        lock(&self.film).clone()
    }

    /// Why it has stopped looking, if it has: usually because QEMU has gone.
    pub fn failure(&self) -> Option<String> {
        lock(&self.failure).clone()
    }

    /// Stops looking, and returns the film.
    pub fn stop(mut self) -> Film {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        lock(&self.film).clone()
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn film_until(qmp: &Mutex<Qmp>, start: Instant, file: &Path, film: &Mutex<Film>, stop: &AtomicBool) -> Result<()> {
    let mut next = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let at = start.elapsed();
        // QEMU has gone when this fails: the film ends there.
        lock(qmp).screendump(file)?;
        let picture = Picture::from_ppm(&fs::read(file)?)?;
        let mut film = lock(film);
        if !film.record(at, picture) {
            film.still(at);
        }
        drop(film);
        next += LOOK_EVERY;
        let now = Instant::now();
        if next > now {
            thread::sleep(next - now);
        } else {
            // Behind: look again at once, and keep the rhythm from here.
            next = now;
        }
    }
    Ok(())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
