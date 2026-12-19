//! Waiting for several descriptors at once: the one `epoll` loop of
//! `mlemd` (docs/design/input.md, "Input and the event loop").

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::time::Duration;

use rustix::event::Timespec;
use rustix::event::epoll::{self, CreateFlags, EventData, EventFlags};
use rustix::io::Errno;

/// An `epoll(7)` instance. Each descriptor is known by a number of the
/// caller's choice.
#[derive(Debug)]
pub struct Poller {
    fd: OwnedFd,
}

impl Poller {
    pub fn new() -> io::Result<Self> {
        Ok(Self { fd: epoll::create(CreateFlags::CLOEXEC)? })
    }

    /// Adds a descriptor to wait for, until it is closed or [`Self::remove`]d.
    pub fn add(&self, source: impl AsFd, number: u64) -> io::Result<()> {
        Ok(epoll::add(&self.fd, source, EventData::new_u64(number), EventFlags::IN)?)
    }

    pub fn remove(&self, source: impl AsFd) -> io::Result<()> {
        Ok(epoll::delete(&self.fd, source)?)
    }

    /// The numbers of the descriptors with something to read: none when
    /// `timeout` has passed first. Without a timeout it waits forever.
    pub fn wait(&self, timeout: Option<Duration>) -> io::Result<Vec<u64>> {
        let mut events = Vec::with_capacity(16);
        let timeout =
            timeout.map(|timeout| Timespec::try_from(timeout).unwrap_or(Timespec { tv_sec: 3600, tv_nsec: 0 }));
        loop {
            match epoll::wait(&self.fd, rustix::buffer::spare_capacity(&mut events), timeout.as_ref()) {
                Ok(_) => return Ok(events.iter().map(|event: &epoll::Event| event.data.u64()).collect()),
                Err(Errno::INTR) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixDatagram;

    use super::*;

    #[test]
    fn reports_what_is_ready() {
        let poller = Poller::new().unwrap();
        let (a, b) = UnixDatagram::pair().unwrap();
        let (c, d) = UnixDatagram::pair().unwrap();
        poller.add(&b, 1).unwrap();
        poller.add(&d, 2).unwrap();
        let soon = Some(Duration::from_millis(10));
        assert!(poller.wait(soon).unwrap().is_empty());
        c.send(b"x").unwrap();
        assert_eq!(poller.wait(soon).unwrap(), [2]);
        poller.remove(&d).unwrap();
        assert!(poller.wait(soon).unwrap().is_empty());
        a.send(b"y").unwrap();
        assert_eq!(poller.wait(None).unwrap(), [1]);
    }
}
