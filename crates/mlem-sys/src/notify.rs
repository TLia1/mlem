//! Telling systemd how the service is: `READY=1` once the VT is in
//! graphics mode, and `WATCHDOG=1` while the loop runs
//! (docs/design/robustness.md: a hung `mlemd` is ended by the watchdog).

use std::io;
use std::os::fd::OwnedFd;
use std::time::Duration;

use rustix::net::{AddressFamily, SendFlags, SocketAddrUnix, SocketFlags, SocketType};

/// systemd's notification socket, connected once at the start.
///
/// The socket is connected rather than named at each message: after the
/// switch to the real root, `/run/systemd/notify` is not in this process's
/// root, but the socket itself is the same, since systemd keeps it across
/// its re-execution.
#[derive(Debug)]
pub struct Notifier {
    socket: Option<OwnedFd>,
    watchdog: Option<Duration>,
}

impl Notifier {
    /// From `$NOTIFY_SOCKET` and `$WATCHDOG_USEC`. Without them, as when
    /// run by hand, it says nothing to anybody.
    pub fn from_environment() -> io::Result<Self> {
        let socket = match std::env::var("NOTIFY_SOCKET") {
            Ok(path) if !path.is_empty() => Some(connect(&path)?),
            _ => None,
        };
        let ours = std::env::var("WATCHDOG_PID").map_or(true, |pid| pid == std::process::id().to_string());
        let watchdog = std::env::var("WATCHDOG_USEC")
            .ok()
            .and_then(|usec| usec.parse().ok())
            .filter(|usec| *usec > 0 && ours)
            .map(Duration::from_micros);
        // So that a program started later does not think it is the service.
        for name in ["NOTIFY_SOCKET", "WATCHDOG_USEC", "WATCHDOG_PID"] {
            // SAFETY: nothing else runs yet: `mlemd` is one thread, and calls this at its start.
            unsafe { std::env::remove_var(name) };
        }
        Ok(Self { socket, watchdog })
    }

    /// How often systemd wants to hear `WATCHDOG=1`: half its limit.
    pub fn watchdog_every(&self) -> Option<Duration> {
        self.watchdog.map(|limit| limit / 2)
    }

    pub fn ready(&self) -> io::Result<()> {
        self.send("READY=1")
    }

    pub fn alive(&self) -> io::Result<()> {
        self.send("WATCHDOG=1")
    }

    pub fn stopping(&self) -> io::Result<()> {
        self.send("STOPPING=1")
    }

    /// One line for `systemctl status`.
    pub fn status(&self, text: &str) -> io::Result<()> {
        self.send(&format!("STATUS={}", text.replace('\n', " ")))
    }

    fn send(&self, message: &str) -> io::Result<()> {
        if let Some(socket) = &self.socket {
            rustix::net::send(socket, message.as_bytes(), SendFlags::NOSIGNAL)?;
        }
        Ok(())
    }
}

/// A datagram socket connected to a path, or to an abstract name (`@…`).
fn connect(path: &str) -> io::Result<OwnedFd> {
    let socket = rustix::net::socket_with(AddressFamily::UNIX, SocketType::DGRAM, SocketFlags::CLOEXEC, None)?;
    let address = match path.strip_prefix('@') {
        Some(name) => SocketAddrUnix::new_abstract_name(name.as_bytes())?,
        None => SocketAddrUnix::new(path)?,
    };
    rustix::net::connect(&socket, &address)?;
    Ok(socket)
}
