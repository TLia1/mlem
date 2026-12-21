//! Plymouth's socket (docs/design/compatibility.md, "The socket"): `mlemd`
//! listens where Plymouth would, reads requests from root, and writes the
//! replies the state machine decides.
//!
//! And Plymouth's command: in the initramfs, `/usr/bin/plymouth` is a link
//! to `mlemd`, which acts as the command when it is called by that name
//! (docs/development/packaging.md). `emergency.service` runs
//! `plymouth --wait quit` there, and `mlem`, the command of the real root,
//! is not in the initramfs.

use std::io::{self, Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::process::{Command, ExitCode, Stdio};

use mlem_core::Event;
use mlem_core::plymouth::client::{self, Invocation};
use mlem_core::plymouth::{self, Answer, Reader};
use mlem_core::secret::Passphrase;
use mlem_core::splash::Reply;
use mlem_sys::poller::Poller;
use mlem_sys::socket::{Listener, Peer};

use crate::log::{debug, info, warning};

/// More would be a client that never closes its connections: PID 1 opens
/// one for each unit, and closes it at once.
const MAX_CONNECTIONS: usize = 64;

#[derive(Debug)]
struct Connection {
    number: u32,
    token: u64,
    stream: UnixStream,
    peer: Peer,
    reader: Reader,
}

#[derive(Debug)]
pub struct Socket {
    pub listener: Option<Listener>,
    connections: Vec<Connection>,
    next: u32,
}

impl Socket {
    /// Listens on Plymouth's socket, or on `mlemd --try`'s: `name`. If
    /// Plymouth itself is there, Mlem goes on without: it still draws and
    /// answers systemd's requests.
    pub fn listen(name: &[u8]) -> Self {
        let listener = match Listener::bind_abstract(name) {
            Ok(listener) => Some(listener),
            Err(e) => {
                warning!("cannot listen on Plymouth's socket: {e}");
                None
            }
        };
        Self { listener, connections: Vec::new(), next: 1 }
    }

    pub fn owns(&self, token: u64) -> bool {
        self.connections.iter().any(|connection| connection.token == token)
    }

    /// Takes the connections that wait. Root's are kept, with a token from
    /// `next_token`; anybody else's are closed at once, before a byte is
    /// read (docs/development/milestones.md, M2: on every connection).
    pub fn accept(&mut self, poller: &Poller, next_token: &mut u64) {
        let Some(listener) = &self.listener else { return };
        loop {
            let (stream, peer) = match listener.accept() {
                Ok(Some(accepted)) => accepted,
                Ok(None) => return,
                Err(e) => {
                    warning!("Plymouth's socket: {e}");
                    return;
                }
            };
            let peer = match peer {
                Ok(peer) if peer.uid == 0 => peer,
                Ok(peer) => {
                    warning!(
                        "Plymouth's socket: PID {} of UID {} is refused: only root may talk to Mlem",
                        peer.pid,
                        peer.uid
                    );
                    continue;
                }
                Err(e) => {
                    warning!("Plymouth's socket: a connection is refused, since who made it is not known: {e}");
                    continue;
                }
            };
            if self.connections.len() >= MAX_CONNECTIONS {
                warning!("Plymouth's socket: PID {} is refused: {MAX_CONNECTIONS} connections are open", peer.pid);
                continue;
            }
            let token = *next_token;
            if let Err(e) = poller.add(&stream, token) {
                warning!("Plymouth's socket: {e}");
                continue;
            }
            *next_token += 1;
            let number = self.next;
            self.next += 1;
            debug!("plymouth {number}: PID {}", peer.pid);
            self.connections.push(Connection { number, token, stream, peer, reader: Reader::default() });
        }
    }

    /// What a connection sent: its requests, and its end, as events. A
    /// request that cannot be read ends the connection, as with Plymouth.
    pub fn read(&mut self, poller: &Poller, token: u64) -> Vec<Event> {
        let Some(index) = self.connections.iter().position(|connection| connection.token == token) else {
            return Vec::new();
        };
        let connection = &mut self.connections[index];
        let mut buffer = [0; 2 * plymouth::MAX_REQUEST];
        let mut events = Vec::new();
        let ended = match connection.stream.read(&mut buffer) {
            Ok(0) => true,
            Ok(len) => {
                connection.reader.push(&buffer[..len]);
                let mut broken = false;
                while let Some(request) = connection.reader.next_request() {
                    match request {
                        Ok(request) => events.push(Event::Plymouth { connection: connection.number, request }),
                        Err(problem) => {
                            warning!("plymouth {}, PID {}: {problem}", connection.number, connection.peer.pid);
                            broken = true;
                            break;
                        }
                    }
                }
                broken
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::Interrupted => false,
            Err(_) => true,
        };
        if ended {
            events.push(Event::PlymouthClosed { connection: connection.number });
            self.close(poller, index);
        }
        events
    }

    /// Writes a reply. The passphrase goes from its own buffer, after the
    /// answer's header, and is never copied. A connection that cannot take
    /// it is closed; the event for that comes when it is read.
    pub fn reply(&mut self, number: u32, reply: Reply, secret: &Passphrase) {
        let Some(connection) = self.connections.iter_mut().find(|connection| connection.number == number) else {
            return;
        };
        let typed = secret.as_str().as_bytes();
        let result = match reply {
            Reply::Ack => connection.stream.write_all(&Answer::Ack.encode()),
            Reply::Nak => connection.stream.write_all(&Answer::Nak.encode()),
            Reply::NoAnswer => connection.stream.write_all(&Answer::NoAnswer.encode()),
            Reply::Typed => connection
                .stream
                .write_all(&plymouth::answer_header(typed.len()))
                .and_then(|()| connection.stream.write_all(typed)),
        };
        if reply == Reply::Typed {
            info!("answered through Plymouth's socket, PID {}", connection.peer.pid);
        }
        // PID 1 does not wait for the answer to `U`.
        if let Err(e) = result
            && e.kind() != io::ErrorKind::BrokenPipe
        {
            debug!("plymouth {number}: {e}");
            let _ = connection.stream.shutdown(std::net::Shutdown::Both);
        }
    }

    fn close(&mut self, poller: &Poller, index: usize) {
        let connection = self.connections.swap_remove(index);
        let _ = poller.remove(&connection.stream);
    }
}

/// At shutdown: if another `mlemd` listens on Plymouth's socket, it is
/// told the phase, and to show the splash again if it had let go. An
/// offline update's `mlemd` is still there when the machine restarts, and
/// keeps showing the update (docs/design/handoff.md, "On the way down").
/// False if nobody listens.
pub fn forward(mode: &plymouth::Mode) -> io::Result<bool> {
    use client::Io;
    let mut stream = match System.connect() {
        Ok(stream) => stream,
        Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => return Ok(false),
        Err(e) => return Err(e),
    };
    for request in
        [plymouth::Request::ChangeMode(mode.clone()), plymouth::Request::Reactivate, plymouth::Request::ShowSplash]
    {
        client::send(&mut stream, &request)?;
    }
    Ok(true)
}

/// `mlemd` called `plymouth`.
pub fn command(arguments: &[String]) -> ExitCode {
    match client::parse(arguments) {
        Invocation::Usage { status: 0, .. } => {
            print!("{}", client::USAGE);
            ExitCode::SUCCESS
        }
        Invocation::Usage { status, problem } => {
            if let Some(problem) = problem {
                eprintln!("plymouth: {problem}");
            }
            eprint!("{}", client::USAGE);
            ExitCode::from(status)
        }
        Invocation::Run(run) => ExitCode::from(client::run(&run, &mut System)),
    }
}

/// The socket, `/bin/sh` and standard output.
#[derive(Debug)]
pub struct System;

impl client::Io for System {
    type Stream = UnixStream;

    fn connect(&mut self) -> io::Result<UnixStream> {
        UnixStream::connect_addr(&SocketAddr::from_abstract_name(plymouth::SOCKET)?)
    }

    fn run(&mut self, command: &str, input: &[u8]) -> bool {
        let child = Command::new("/bin/sh").arg("-c").arg(command).stdin(Stdio::piped()).spawn();
        let Ok(mut child) = child else { return false };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(input);
        }
        child.wait().is_ok_and(|status| status.success())
    }

    fn print(&mut self, bytes: &[u8]) {
        let mut out = io::stdout().lock();
        let _ = out.write_all(bytes);
        let _ = out.flush();
    }
}
