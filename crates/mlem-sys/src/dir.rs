//! Directories opened once, and everything under them opened relative to
//! them (docs/development/README.md, "Build rules": no absolute path after
//! the start).
//!
//! A mount that systemd moves at the switch to the real root is the same
//! mount, so a descriptor for `/dev` opened in the initramfs finds a new
//! keyboard after the switch as before it.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use rustix::fs::{AtFlags, Mode, OFlags};
use rustix::io::Errno;
use rustix::net::{AddressFamily, SendFlags, SocketAddrUnix, SocketFlags, SocketType};

/// An open directory.
#[derive(Debug)]
pub struct Dir {
    fd: OwnedFd,
}

/// How to open a file under a [`Dir`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    ReadWrite,
}

impl Dir {
    /// Opens a directory by its absolute path. Only at the start: `mlemd`
    /// opens `/dev`, `/sys`, `/run` and `/proc` this way, and nothing else.
    pub fn open(path: &str) -> io::Result<Self> {
        let flags = OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC;
        let fd = rustix::fs::open(path, flags, Mode::empty()).map_err(|e| named(e.into(), path))?;
        Ok(Self { fd })
    }

    /// A directory under this one.
    pub fn dir(&self, name: &str) -> io::Result<Self> {
        let flags = OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC;
        let fd = rustix::fs::openat(&self.fd, name, flags, Mode::empty()).map_err(|e| named(e.into(), name))?;
        Ok(Self { fd })
    }

    /// Creates a directory under this one, and those above it, unless they
    /// are there already.
    pub fn create_dirs(&self, name: &str, mode: u32) -> io::Result<()> {
        let mut path = String::new();
        for part in name.split('/').filter(|part| !part.is_empty()) {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(part);
            match rustix::fs::mkdirat(&self.fd, path.as_str(), Mode::from_raw_mode(mode)) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(e) => return Err(named(e.into(), &path)),
            }
        }
        Ok(())
    }

    /// A file under this one, never through a symbolic link at its end, and
    /// without blocking: devices and files in `/run` alike.
    pub fn file(&self, name: &str, access: Access) -> io::Result<File> {
        let access = match access {
            Access::Read => OFlags::RDONLY,
            Access::ReadWrite => OFlags::RDWR,
        };
        let flags = access | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::NOCTTY;
        let fd = rustix::fs::openat(&self.fd, name, flags, Mode::empty()).map_err(|e| named(e.into(), name))?;
        Ok(fd.into())
    }

    /// Writes a small file under this one, replacing what was there.
    pub fn write(&self, name: &str, contents: &[u8], mode: u32) -> io::Result<()> {
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        let fd =
            rustix::fs::openat(&self.fd, name, flags, Mode::from_raw_mode(mode)).map_err(|e| named(e.into(), name))?;
        let mut written = 0;
        while written < contents.len() {
            written += rustix::io::write(&fd, &contents[written..])?;
        }
        Ok(())
    }

    /// Puts `from` in the place of `to`, at once: a reader finds the old
    /// file or the new one, never half of one.
    pub fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        rustix::fs::renameat(&self.fd, from, &self.fd, to).map_err(|e| named(e.into(), to))
    }

    /// Removes a file under this one. One that is not there is no error.
    pub fn remove(&self, name: &str) -> io::Result<()> {
        match rustix::fs::unlinkat(&self.fd, name, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(e) => Err(named(e.into(), name)),
        }
    }

    /// Removes an empty directory under this one. One that is not there,
    /// or not empty, is left.
    pub fn remove_dir(&self, name: &str) -> io::Result<()> {
        match rustix::fs::unlinkat(&self.fd, name, AtFlags::REMOVEDIR) {
            Ok(()) | Err(Errno::NOENT | Errno::NOTEMPTY) => Ok(()),
            Err(e) => Err(named(e.into(), name)),
        }
    }

    /// The whole of a small file, at most `limit` bytes of it.
    pub fn read(&self, name: &str, limit: usize) -> io::Result<Vec<u8>> {
        let file = self.file(name, Access::Read)?;
        read_at_most(&file, limit)
    }

    /// Whether there is something by that name, without following a link at its end.
    pub fn exists(&self, name: &str) -> bool {
        rustix::fs::statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW).is_ok()
    }

    /// The names in it, without `.` and `..`.
    pub fn names(&self) -> io::Result<Vec<String>> {
        let mut names = Vec::new();
        let mut entries = rustix::fs::Dir::read_from(&self.fd)?;
        while let Some(entry) = entries.read() {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy();
            if name != "." && name != ".." {
                names.push(name.into_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    /// Makes this the working directory. Some calls only take a path, which
    /// is then a name in here: [`Self::send_datagram`], and inotify's watches.
    pub fn enter(&self) -> io::Result<()> {
        Ok(rustix::process::fchdir(&self.fd)?)
    }

    /// Sends one datagram to the socket `name` in this directory, from a
    /// socket of its own, and leaves this as the working directory.
    ///
    /// A socket's address is a path, and an absolute one would not lead to
    /// `/run` after the switch to the real root: the name is looked up
    /// relative to the working directory instead.
    pub fn send_datagram(&self, name: &str, data: &[u8]) -> io::Result<()> {
        if name.is_empty() || name.contains('/') || name == "." || name == ".." {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{name:?} is not a name in a folder")));
        }
        self.enter()?;
        let socket = rustix::net::socket_with(AddressFamily::UNIX, SocketType::DGRAM, SocketFlags::CLOEXEC, None)?;
        let address = SocketAddrUnix::new(name)?;
        rustix::net::sendto(&socket, data, SendFlags::empty(), &address).map_err(|e| named(e.into(), name))?;
        Ok(())
    }
}

impl AsFd for Dir {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

/// Reads to the end, or to `limit` bytes: a file that is larger fails.
pub fn read_at_most(file: &File, limit: usize) -> io::Result<Vec<u8>> {
    let mut contents = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let read = match rustix::io::read(file, &mut chunk) {
            Ok(read) => read,
            Err(Errno::INTR) => continue,
            Err(e) => return Err(e.into()),
        };
        if read == 0 {
            return Ok(contents);
        }
        if contents.len() + read > limit {
            return Err(io::Error::new(io::ErrorKind::FileTooLarge, format!("larger than {limit} bytes")));
        }
        contents.extend_from_slice(&chunk[..read]);
    }
}

/// An error that says which file it was about.
fn named(e: io::Error, name: &str) -> io::Error {
    io::Error::new(e.kind(), Named { name: name.to_owned(), error: e })
}

/// An error about a name in a folder, which keeps the kernel's.
#[derive(Debug)]
struct Named {
    name: String,
    error: io::Error,
}

impl std::fmt::Display for Named {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.name, self.error)
    }
}

impl std::error::Error for Named {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

/// The kernel's error number behind `error`, also when a [`Dir`] has put
/// the name in front of it.
pub fn os_error(error: &io::Error) -> Option<i32> {
    error.raw_os_error().or_else(|| error.get_ref()?.downcast_ref::<Named>()?.error.raw_os_error())
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixDatagram;

    use super::*;

    #[test]
    fn names_keep_the_error_number() {
        let (path, dir) = scratch("errno");
        let e = dir.file("missing", Access::Read).unwrap_err();
        assert_eq!((e.kind(), os_error(&e)), (io::ErrorKind::NotFound, Some(2)));
        assert_eq!(e.to_string(), "missing: No such file or directory (os error 2)");
        std::fs::remove_dir_all(path).unwrap();
    }

    fn scratch(name: &str) -> (std::path::PathBuf, Dir) {
        let path = std::env::temp_dir().join(format!("mlem-sys-dir-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir(&path).unwrap();
        let dir = Dir::open(path.to_str().unwrap()).unwrap();
        (path, dir)
    }

    #[test]
    fn opens_relative_to_itself() {
        let (path, dir) = scratch("relative");
        dir.create_dirs("systemd/ask-password", 0o755).unwrap();
        dir.create_dirs("systemd/ask-password", 0o755).unwrap();
        let sub = dir.dir("systemd/ask-password").unwrap();
        sub.write("ask.1", b"[Ask]\n", 0o644).unwrap();
        assert_eq!(sub.names().unwrap(), ["ask.1"]);
        assert_eq!(sub.read("ask.1", 100).unwrap(), b"[Ask]\n");
        assert_eq!(sub.read("ask.1", 3).unwrap_err().kind(), io::ErrorKind::FileTooLarge);
        assert!(sub.exists("ask.1") && !sub.exists("ask.2"));
        std::os::unix::fs::symlink("ask.1", path.join("systemd/ask-password/link")).unwrap();
        assert!(sub.file("link", Access::Read).is_err(), "a link is not followed");
        std::fs::remove_dir_all(&path).unwrap();
    }

    #[test]
    fn renames_and_removes() {
        let (path, dir) = scratch("rename");
        dir.create_dirs("mlem", 0o755).unwrap();
        let sub = dir.dir("mlem").unwrap();
        sub.write("record.new", b"new", 0o644).unwrap();
        sub.write("record", b"old", 0o644).unwrap();
        sub.rename("record.new", "record").unwrap();
        assert_eq!(sub.names().unwrap(), ["record"]);
        assert_eq!(sub.read("record", 10).unwrap(), b"new");
        dir.remove_dir("mlem").unwrap();
        assert!(dir.exists("mlem"), "not empty: left");
        sub.remove("record").unwrap();
        sub.remove("record").unwrap();
        dir.remove_dir("mlem").unwrap();
        dir.remove_dir("mlem").unwrap();
        assert!(!dir.exists("mlem"));
        std::fs::remove_dir_all(&path).unwrap();
    }

    #[test]
    fn sends_to_a_socket_by_its_name() {
        let _turn = crate::WORKING_DIRECTORY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (path, dir) = scratch("socket");
        let receiver = UnixDatagram::bind(path.join("sck.1")).unwrap();
        let here = std::env::current_dir().unwrap();
        dir.send_datagram("sck.1", b"+mlem").unwrap();
        std::env::set_current_dir(here).unwrap();
        let mut buffer = [0; 16];
        let len = receiver.recv(&mut buffer).unwrap();
        assert_eq!(&buffer[..len], b"+mlem");
        assert!(dir.send_datagram("../sck.1", b"x").is_err());
        std::fs::remove_dir_all(&path).unwrap();
    }
}
