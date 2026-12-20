//! The memory that the renderer draws an output into and `mlemd` copies
//! from: a memory file, mapped by both (docs/design/architecture.md,
//! "Messages"). Its size is sealed, so that neither can make the other's
//! mapping fault by cutting the file short.

use std::ffi::CStr;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::ptr::NonNull;

use rustix::fs::{MemfdFlags, SealFlags};
use rustix::mm::{MapFlags, ProtFlags};

/// The seals that every such file has.
const SEALS: SealFlags = SealFlags::SHRINK.union(SealFlags::GROW).union(SealFlags::SEAL);

/// A memory file, mapped for reading and writing.
#[derive(Debug)]
pub struct Shared {
    fd: OwnedFd,
    at: NonNull<u8>,
    len: usize,
}

impl Shared {
    /// A new one of `len` bytes, all zero, close-on-exec.
    pub fn create(name: &CStr, len: usize) -> io::Result<Self> {
        if len == 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let fd = rustix::fs::memfd_create(name, MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?;
        rustix::fs::ftruncate(&fd, len as u64)?;
        rustix::fs::fcntl_add_seals(&fd, SEALS)?;
        Self::map(fd, len)
    }

    /// One that another process made and sent: it has to be sealed as
    /// [`Shared::create`] seals it.
    pub fn open(fd: OwnedFd) -> io::Result<Self> {
        let seals = rustix::fs::fcntl_get_seals(&fd)?;
        if !seals.contains(SealFlags::SHRINK | SealFlags::GROW) {
            return Err(io::Error::other("the memory file is not sealed"));
        }
        let len = usize::try_from(rustix::fs::fstat(&fd)?.st_size).map_err(io::Error::other)?;
        if len == 0 {
            return Err(io::Error::other("the memory file is empty"));
        }
        Self::map(fd, len)
    }

    fn map(fd: OwnedFd, len: usize) -> io::Result<Self> {
        let protection = ProtFlags::READ | ProtFlags::WRITE;
        // SAFETY: a new mapping, at a place the kernel chooses, of a file
        // whose size is sealed: it stays valid until `munmap` in `drop`.
        let at = unsafe { rustix::mm::mmap(std::ptr::null_mut(), len, protection, MapFlags::SHARED, &fd, 0) }?;
        let at = NonNull::new(at.cast::<u8>()).ok_or_else(|| io::Error::other("mmap gave a null pointer"))?;
        Ok(Self { fd, at, len })
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// What it holds now. The other process may write to it meanwhile: the
    /// messages say when it does not.
    pub fn bytes(&self) -> &[u8] {
        // SAFETY: `at` maps `len` bytes for as long as `self` lives. Another
        // process may change them: they are plain bytes, read as such.
        unsafe { std::slice::from_raw_parts(self.at.as_ptr(), self.len) }
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: as above, and `&mut self` keeps this process from making
        // another slice of it meanwhile.
        unsafe { std::slice::from_raw_parts_mut(self.at.as_ptr(), self.len) }
    }
}

impl AsFd for Shared {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: the mapping made in `map`, which no slice outlives: they
        // borrow `self`.
        let _ = unsafe { rustix::mm::munmap(self.at.as_ptr().cast(), self.len) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_see_the_same_bytes() {
        let mut one = Shared::create(c"mlem-test", 4096).unwrap();
        let fd = rustix::io::fcntl_dupfd_cloexec(&one, 0).unwrap();
        let other = Shared::open(fd).unwrap();
        one.bytes_mut()[100] = 7;
        assert_eq!((other.len(), other.bytes()[100]), (4096, 7));
        assert!(rustix::fs::ftruncate(&one, 10).is_err(), "it cannot be cut short");
        let unsealed = rustix::fs::memfd_create(c"mlem-test", MemfdFlags::CLOEXEC).unwrap();
        rustix::fs::ftruncate(&unsealed, 4096).unwrap();
        assert!(Shared::open(unsealed).is_err());
    }
}
