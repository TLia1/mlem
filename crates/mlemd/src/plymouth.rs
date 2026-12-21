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
use mlem_sys::Dir;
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
    /// The process's name, from `/proc`, for the log.
    name: String,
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
    pub fn accept(&mut self, poller: &Poller, next_token: &mut u64, proc: &Dir) {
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
            let name = process_name(proc, peer.pid);
            self.connections.push(Connection { number, token, stream, peer, name, reader: Reader::default() });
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
                        Ok(request) => {
                            if let Some(what) = handoff(&request) {
                                info!("plymouth: {what} from PID {} ({})", connection.peer.pid, connection.name);
                            }
                            events.push(Event::Plymouth { connection: connection.number, request });
                        }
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
            info!("plymouth: answered PID {} ({})", connection.peer.pid, connection.name);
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

/// The requests that `mlem log` tells the boot by (docs/design/robustness.md,
/// "Logging"): who took the display, who gave it back, who said `quit`, and
/// who asked through Plymouth. Not PID 1's `U`, one for each unit.
fn handoff(request: &plymouth::Request) -> Option<String> {
    use plymouth::Request;
    Some(match request {
        Request::Deactivate => "deactivate".to_owned(),
        Request::Reactivate => "reactivate".to_owned(),
        Request::Quit { retain: true } => "quit --retain-splash".to_owned(),
        Request::Quit { retain: false } => "quit".to_owned(),
        Request::HideSplash => "hide-splash".to_owned(),
        Request::ShowSplash => "show-splash".to_owned(),
        Request::ChangeMode(mode) => format!("change-mode {}", mode.name()),
        // The prompt is the question, never an answer.
        Request::Password(prompt) => format!("ask-for-password {prompt:?}"),
        Request::Question(prompt) => format!("ask-question {prompt:?}"),
        _ => return None,
    })
}

/// `/proc/PID/comm`, or `?` for a process that has gone already. The
/// `plymouth` command is what others run, so for it the name of the one
/// that ran it follows: "plymouth, run by mrrpd" says who asked.
fn process_name(proc: &Dir, pid: u32) -> String {
    let Some(name) = command_name(proc, pid) else { return "?".to_owned() };
    if !matches!(name.as_str(), "plymouth" | "mlem") {
        return name;
    }
    match parent(proc, pid).and_then(|parent| command_name(proc, parent)) {
        Some(parent) => format!("{name}, run by {parent}"),
        None => name,
    }
}

fn command_name(proc: &Dir, pid: u32) -> Option<String> {
    let bytes = proc.read(&format!("{pid}/comm"), 64).ok()?;
    Some(String::from_utf8_lossy(&bytes).trim().to_owned()).filter(|name| !name.is_empty())
}

/// The parent's PID, from `/proc/PID/stat`: after the name, which may hold
/// spaces and parentheses, come the state and then the parent.
fn parent(proc: &Dir, pid: u32) -> Option<u32> {
    let bytes = proc.read(&format!("{pid}/stat"), 1024).ok()?;
    let stat = String::from_utf8_lossy(&bytes);
    stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()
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

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(name: &str, processes: &[(u32, &str, u32)]) -> (std::path::PathBuf, Dir) {
        let path = std::env::temp_dir().join(format!("mlemd-proc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        for (pid, comm, parent) in processes {
            let folder = path.join(pid.to_string());
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("comm"), format!("{comm}\n")).unwrap();
            std::fs::write(folder.join("stat"), format!("{pid} ({comm}) S {parent} {pid} {pid} 0 -1\n")).unwrap();
        }
        let dir = Dir::open(path.to_str().unwrap()).unwrap();
        (path, dir)
    }

    #[test]
    fn who_ran_the_command() {
        let (path, dir) =
            proc("ran", &[(1, "systemd", 0), (40, "mrrpd", 1), (41, "plymouth", 40), (42, "plymouth", 1)]);
        assert_eq!(process_name(&dir, 41), "plymouth, run by mrrpd");
        assert_eq!(process_name(&dir, 42), "plymouth, run by systemd");
        assert_eq!(process_name(&dir, 40), "mrrpd");
        assert_eq!(process_name(&dir, 99), "?");
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn a_name_with_a_parenthesis() {
        let (path, dir) = proc("paren", &[(7, "sd(x) y", 1), (8, "plymouth", 7)]);
        assert_eq!(parent(&dir, 7), Some(1));
        assert_eq!(process_name(&dir, 8), "plymouth, run by sd(x) y");
        std::fs::remove_dir_all(path).unwrap();
    }
}
