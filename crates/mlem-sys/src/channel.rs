//! The socket between `mlemd` and the renderer: `SOCK_SEQPACKET`, so that
//! each message arrives whole, with the descriptors of the outputs' memory
//! files beside them (docs/design/architecture.md, "Messages"). Made after
//! Mrrp's `mrrp-sys` socket, with more than one descriptor a message.

use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, FromRawFd, OwnedFd};

use rustix::io::Errno;
use rustix::net::{
    AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, SocketFlags, SocketType, recvmsg, sendmsg, socketpair,
};

/// The most descriptors that one message carries: one for each output.
pub const MAX_FDS: usize = 16;

/// One end of the connection.
#[derive(Debug)]
pub struct Channel {
    fd: OwnedFd,
}

/// What [`Channel::try_receive`] found.
#[derive(Debug)]
pub enum Incoming {
    /// A message of this length, and the descriptors that came with it.
    Message(usize, Vec<OwnedFd>),
    /// Nothing now, maybe later.
    Nothing,
    /// The other end is gone, and everything it sent has been read.
    Closed,
}

impl Channel {
    /// Two ends, both close-on-exec.
    pub fn pair() -> io::Result<(Self, Self)> {
        let (a, b) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)?;
        Ok((Self { fd: a }, Self { fd: b }))
    }

    /// The end that a process was started with, at `fd`. It is checked to
    /// be a socket of the right kind, and is made close-on-exec.
    pub fn inherited(fd: i32) -> io::Result<Self> {
        let fd = take(fd)?;
        if rustix::net::sockopt::socket_type(&fd)? != SocketType::SEQPACKET {
            return Err(io::Error::other(format!("descriptor {} is no SOCK_SEQPACKET socket", fd_number(&fd))));
        }
        Ok(Self { fd })
    }

    /// Sends one message. Never waits: if the other end has stopped reading
    /// for so long that the buffer is full, that is an error.
    pub fn send(&self, message: &[u8], fds: &[BorrowedFd<'_>]) -> io::Result<()> {
        // An empty one would look like the end of the connection.
        if message.is_empty() || fds.len() > MAX_FDS {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        if !fds.is_empty() && !control.push(SendAncillaryMessage::ScmRights(fds)) {
            return Err(io::Error::other("no room for the descriptors"));
        }
        let flags = SendFlags::NOSIGNAL | SendFlags::DONTWAIT;
        sendmsg(&self.fd, &[IoSlice::new(message)], &mut control, flags)?;
        Ok(())
    }

    /// Takes the next message, without waiting for one. A message that does
    /// not fit in `buffer` is an error.
    pub fn try_receive(&self, buffer: &mut [u8]) -> io::Result<Incoming> {
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let flags = RecvFlags::CMSG_CLOEXEC | RecvFlags::DONTWAIT;
        let message = match recvmsg(&self.fd, &mut [IoSliceMut::new(buffer)], &mut control, flags) {
            Ok(message) => message,
            Err(Errno::AGAIN | Errno::INTR) => return Ok(Incoming::Nothing),
            // The other end went away without reading everything.
            Err(Errno::CONNRESET) => return Ok(Incoming::Closed),
            Err(e) => return Err(e.into()),
        };
        let mut fds = Vec::new();
        for part in control.drain() {
            if let RecvAncillaryMessage::ScmRights(received) = part {
                fds.extend(received);
            }
        }
        if message.flags.intersects(ReturnFlags::TRUNC | ReturnFlags::CTRUNC) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "a message is too long"));
        }
        if message.bytes == 0 {
            return Ok(Incoming::Closed);
        }
        Ok(Incoming::Message(message.bytes, fds))
    }

    /// Waits up to `timeout` for the next message.
    pub fn receive(&self, buffer: &mut [u8], timeout: Option<std::time::Duration>) -> io::Result<Incoming> {
        let deadline = timeout.map(|timeout| std::time::Instant::now() + timeout);
        loop {
            let left = deadline.map(|deadline| deadline.saturating_duration_since(std::time::Instant::now()));
            let left = left.map(|left| rustix::time::Timespec::try_from(left).unwrap_or_default());
            let mut fds = [rustix::event::PollFd::new(&self.fd, rustix::event::PollFlags::IN)];
            match rustix::event::poll(&mut fds, left.as_ref()) {
                Ok(0) => return Ok(Incoming::Nothing),
                Ok(_) | Err(Errno::INTR) => {}
                Err(e) => return Err(e.into()),
            }
            match self.try_receive(buffer)? {
                Incoming::Nothing if deadline.is_none_or(|deadline| std::time::Instant::now() < deadline) => {}
                incoming => return Ok(incoming),
            }
        }
    }
}

impl AsFd for Channel {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

impl From<Channel> for OwnedFd {
    fn from(channel: Channel) -> Self {
        channel.fd
    }
}

/// Takes a descriptor that the process was started with, after checking
/// that it is open, and makes it close-on-exec.
pub fn take(fd: i32) -> io::Result<OwnedFd> {
    // SAFETY: F_GETFD only asks about the descriptor, whatever it is.
    if unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
        return Err(io::Error::other(format!("descriptor {fd} is not open")));
    }
    // SAFETY: the descriptor is open, as asked above, and nothing else in
    // this process owns it: it was there before `main`, and is taken once.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::CLOEXEC)?;
    Ok(fd)
}

fn fd_number(fd: &OwnedFd) -> i32 {
    use std::os::fd::AsRawFd;
    fd.as_raw_fd()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_arrive_whole_with_their_descriptors() {
        let (a, b) = Channel::pair().unwrap();
        let mut buffer = [0; 64];
        assert!(matches!(b.try_receive(&mut buffer).unwrap(), Incoming::Nothing));
        let (x, y) = Channel::pair().unwrap();
        a.send(b"hello", &[x.as_fd(), y.as_fd()]).unwrap();
        a.send(b"again", &[]).unwrap();
        let Incoming::Message(5, fds) = b.receive(&mut buffer, None).unwrap() else { panic!("no message") };
        assert_eq!((&buffer[..5], fds.len()), (&b"hello"[..], 2));
        let Incoming::Message(5, fds) = b.try_receive(&mut buffer).unwrap() else { panic!("no message") };
        assert!(fds.is_empty());
        assert!(a.send(&[0; 100], &[]).is_ok());
        assert!(b.try_receive(&mut buffer).is_err(), "too long for the buffer");
        drop(a);
        assert!(matches!(b.receive(&mut buffer, None).unwrap(), Incoming::Closed));
        let started = std::time::Instant::now();
        assert!(matches!(
            x.receive(&mut buffer, Some(std::time::Duration::from_millis(20))).unwrap(),
            Incoming::Nothing
        ));
        assert!(started.elapsed() >= std::time::Duration::from_millis(20));
    }
}
