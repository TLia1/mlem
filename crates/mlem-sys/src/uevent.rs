//! The kernel's own uevents: cards and keyboards as they come and go,
//! before udev has run its rules (docs/design/rendering.md, "Finding the
//! screens"). `mlem_core::uevent` reads what they say.

use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use rustix::io::Errno;
use rustix::net::netlink::{self, SocketAddrNetlink};
use rustix::net::{AddressFamily, RecvFlags, SocketFlags, SocketType};

/// The kernel's multicast group. udev's own messages go to group 2.
const KERNEL_GROUP: u32 = 1;

/// A netlink socket that hears the kernel's uevents.
#[derive(Debug)]
pub struct Uevents {
    socket: OwnedFd,
}

impl Uevents {
    pub fn open() -> io::Result<Self> {
        let socket = rustix::net::socket_with(
            AddressFamily::NETLINK,
            SocketType::DGRAM,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            Some(netlink::KOBJECT_UEVENT),
        )?;
        // Many come at once while drivers load: room for them, if root may.
        let _ = rustix::net::sockopt::set_socket_recv_buffer_size_force(&socket, 1 << 20);
        rustix::net::bind(&socket, &SocketAddrNetlink::new(0, KERNEL_GROUP))?;
        Ok(Self { socket })
    }

    /// The messages since the last call, from the kernel only (security.md:
    /// "Only messages from the kernel itself (sender 0)").
    pub fn messages(&self) -> io::Result<Vec<Vec<u8>>> {
        let mut messages = Vec::new();
        let mut buffer = vec![0u8; 8192];
        loop {
            let (len, _, sender) = match rustix::net::recvfrom(&self.socket, &mut buffer[..], RecvFlags::empty()) {
                Ok(received) => received,
                Err(Errno::AGAIN) => return Ok(messages),
                Err(Errno::INTR) => continue,
                // Messages were lost: the caller looks at the devices again.
                Err(Errno::NOBUFS) => {
                    messages.push(Vec::new());
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            let from_kernel = sender
                .and_then(|sender| SocketAddrNetlink::try_from(sender).ok())
                .is_some_and(|sender| sender.pid() == 0);
            if from_kernel {
                messages.push(buffer[..len].to_vec());
            }
        }
    }
}

impl AsFd for Uevents {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.socket.as_fd()
    }
}
