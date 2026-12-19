//! Plymouth's socket for `mlemd` (docs/design/compatibility.md, "The
//! socket"): an abstract stream socket, and who is at the other end of each
//! connection.
//!
//! An abstract socket lives in the network namespace, not in a folder, so
//! it is the same after the switch to the real root. It has no file
//! permissions either: anyone may connect, and `mlemd` asks the kernel who
//! did, on every connection.

use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};

/// Who made a connection, as the kernel saw it at `connect()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Peer {
    pub pid: u32,
    pub uid: u32,
}

#[derive(Debug)]
pub struct Listener {
    inner: UnixListener,
}

impl Listener {
    /// Listens on the abstract socket `name`, given without its leading NUL.
    /// Fails if another process listens there already.
    pub fn bind_abstract(name: &[u8]) -> io::Result<Self> {
        let inner = UnixListener::bind_addr(&SocketAddr::from_abstract_name(name)?)?;
        inner.set_nonblocking(true)?;
        Ok(Self { inner })
    }

    /// The next connection that waits, non-blocking and closed on `exec`,
    /// with who made it. None when no connection waits.
    pub fn accept(&self) -> io::Result<Option<(UnixStream, io::Result<Peer>)>> {
        match self.inner.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(true)?;
                let peer = peer(&stream);
                Ok(Some((stream, peer)))
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e),
        }
    }
}

impl AsFd for Listener {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.inner.as_fd()
    }
}

/// `SO_PEERCRED`.
pub fn peer(stream: impl AsFd) -> io::Result<Peer> {
    let credentials = rustix::net::sockopt::socket_peercred(stream)?;
    let pid = u32::try_from(credentials.pid.as_raw_nonzero().get()).unwrap_or(0);
    Ok(Peer { pid, uid: credentials.uid.as_raw() })
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use super::*;

    #[test]
    fn knows_who_connected() {
        let name = format!("mlem-sys-test-{}", std::process::id());
        let listener = Listener::bind_abstract(name.as_bytes()).unwrap();
        assert!(Listener::bind_abstract(name.as_bytes()).is_err(), "bound twice");
        assert!(listener.accept().unwrap().is_none());

        let mut client = UnixStream::connect_addr(&SocketAddr::from_abstract_name(name.as_bytes()).unwrap()).unwrap();
        let (mut server, peer) = listener.accept().unwrap().unwrap();
        let peer = peer.unwrap();
        assert_eq!(peer.pid, std::process::id());
        assert_eq!(peer.uid, rustix::process::getuid().as_raw());

        client.write_all(b"P\0").unwrap();
        let mut buffer = [0; 8];
        assert_eq!(server.read(&mut buffer).unwrap(), 2);
        // Non-blocking: nothing more to read yet.
        assert_eq!(server.read(&mut buffer).unwrap_err().kind(), io::ErrorKind::WouldBlock);
    }
}
