//! Watching a directory for files that come and go: systemd's password
//! requests (docs/design/unlocking.md, "How systemd asks").

use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use rustix::io::Errno;

use crate::dir::Dir;

/// One inotify instance that watches one directory.
#[derive(Debug)]
pub struct Watch {
    fd: OwnedFd,
}

/// A change in the directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// A file was written and closed, or moved in: it is complete.
    Written(String),
    /// A file was deleted or moved away.
    Gone(String),
    /// Changes were lost because too many came at once: read the directory again.
    Overflow,
}

impl Watch {
    /// Watches `dir`. inotify only takes paths, so this makes `dir` the
    /// working directory and watches `.`: the watch follows the directory
    /// itself, wherever it is mounted later.
    pub fn new(dir: &Dir) -> io::Result<Self> {
        let fd = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
        dir.enter()?;
        let flags = WatchFlags::CLOSE_WRITE | WatchFlags::MOVED_TO | WatchFlags::DELETE | WatchFlags::MOVED_FROM;
        inotify::add_watch(&fd, ".", flags | WatchFlags::ONLYDIR)?;
        Ok(Self { fd })
    }

    /// What changed since the last call.
    pub fn changes(&self) -> io::Result<Vec<Change>> {
        let mut buffer = [MaybeUninit::<u8>::uninit(); 4096];
        let mut reader = inotify::Reader::new(&self.fd, &mut buffer);
        let mut changes = Vec::new();
        loop {
            let event = match reader.next() {
                Ok(event) => event,
                Err(Errno::AGAIN) => return Ok(changes),
                Err(Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
            };
            let flags = event.events();
            if flags.contains(ReadFlags::QUEUE_OVERFLOW) {
                changes.push(Change::Overflow);
                continue;
            }
            let Some(name) = event.file_name() else { continue };
            let name = name.to_string_lossy().into_owned();
            if flags.intersects(ReadFlags::CLOSE_WRITE | ReadFlags::MOVED_TO) {
                changes.push(Change::Written(name));
            } else if flags.intersects(ReadFlags::DELETE | ReadFlags::MOVED_FROM) {
                changes.push(Change::Gone(name));
            }
        }
    }
}

impl AsFd for Watch {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sees_files_come_and_go() {
        let _turn = crate::WORKING_DIRECTORY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let path = std::env::temp_dir().join(format!("mlem-sys-inotify-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir(&path).unwrap();
        let here = std::env::current_dir().unwrap();
        let watch = Watch::new(&Dir::open(path.to_str().unwrap()).unwrap()).unwrap();
        std::env::set_current_dir(here).unwrap();
        assert_eq!(watch.changes().unwrap(), []);
        std::fs::write(path.join("ask.1"), "x").unwrap();
        std::fs::write(path.join("tmp"), "y").unwrap();
        std::fs::rename(path.join("tmp"), path.join("ask.2")).unwrap();
        std::fs::remove_file(path.join("ask.1")).unwrap();
        let changes = watch.changes().unwrap();
        assert_eq!(
            changes,
            [
                Change::Written("ask.1".into()),
                Change::Written("tmp".into()),
                Change::Gone("tmp".into()),
                Change::Written("ask.2".into()),
                Change::Gone("ask.1".into()),
            ]
        );
        std::fs::remove_dir_all(&path).unwrap();
    }
}
