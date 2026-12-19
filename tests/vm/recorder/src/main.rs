//! Records what systemd, the `plymouth` command and Plymouth's daemon send
//! each other, byte for byte, in the test VM (`cargo xtask record`,
//! docs/design/compatibility.md, "The socket").
//!
//! `plymouthd` runs in a network namespace of its own, where its abstract
//! socket is out of everybody's reach (`PrivateNetwork=yes` in
//! tests/vm/initcpio/units/plymouth-start.service.d). The recorder listens
//! where `plymouthd` would have, in everybody else's namespace, passes each
//! connection on to it, and says over the VM's port `mlem.probe` what went
//! each way:
//!
//! ```text
//! clock SECONDS              CLOCK_MONOTONIC when it started
//! connection N PID UID HEX   somebody connected; HEX is its /proc/PID/cmdline
//! > N MS HEX                 what the client sent, MS after the start
//! < N MS HEX                 what Plymouth answered
//! alone N                    Plymouth has gone: the recorder keeps what the
//!                            client sends, and answers nothing
//! closed N MS                the connection's end
//! real-root                  PID 1 is in the real root, and so is the recorder
//! ran CODE HEX ARGUMENTS     after run: the exit status, what it printed,
//!                            and its arguments, tab-separated, as hex
//! released                   after release
//! log LINE                   after journal, one for each line of the boot's journal
//! logged                     the end of those
//! error TEXT
//! ```
//!
//! It does what xtask says: `run` with the arguments after it, separated by
//! tabs, runs `plymouth` with them; `release` lets `plymouth-quit.service`
//! and `plymouth-quit-wait.service` go on (their drop-ins wait for it);
//! `journal` sends the boot's journal, for what went wrong. It
//! is static, so that it goes on after the switch to the real root.

mod port;

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::AsFd;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram, UnixListener, UnixStream};
use std::process::{Command, ExitCode};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use rustix::fs::{AtFlags, Mode, OFlags};
use rustix::thread::LinkNameSpaceType;

use crate::port::Port;

/// `PLY_BOOT_PROTOCOL_TRIMMED_ABSTRACT_SOCKET_PATH`.
const SOCKET: &[u8] = b"/org/freedesktop/plymouthd";
/// Where `plymouth-start.service` has `plymouthd` write its PID.
const PID_FILE: &str = "/run/plymouth/pid";
/// What the drop-ins of `plymouth-quit.service` and `plymouth-quit-wait.service` wait for.
const RELEASED: &str = "/run/mlem-vm/recorded";

/// When the recorder started: every time it says is counted from here.
static START: OnceLock<Instant> = OnceLock::new();

fn main() -> ExitCode {
    let port = match Port::open() {
        Ok(port) => port,
        Err(e) => {
            eprintln!("mlem-vm-recorder: {e:#}");
            return ExitCode::FAILURE;
        }
    };
    START.get_or_init(Instant::now);
    let clock = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    port.say(&format!("clock {}.{:09}", clock.tv_sec, clock.tv_nsec));
    let spaces = match Spaces::find() {
        Ok(spaces) => Arc::new(spaces),
        Err(e) => {
            port.say(&format!("error {e:#}"));
            return ExitCode::FAILURE;
        }
    };
    let listener = match UnixListener::bind_addr(&SocketAddr::from_abstract_name(SOCKET).expect("a short name")) {
        Ok(listener) => listener,
        Err(e) => {
            port.say(&format!("error listening where plymouthd would: {e}"));
            return ExitCode::FAILURE;
        }
    };
    let accepting = (port.clone(), spaces);
    thread::spawn(move || {
        let (port, spaces) = accepting;
        let numbers = AtomicU32::new(1);
        for client in listener.incoming() {
            let client = match client {
                Ok(client) => client,
                Err(e) => {
                    port.say(&format!("error accepting: {e}"));
                    continue;
                }
            };
            let n = numbers.fetch_add(1, Ordering::Relaxed);
            let (port, spaces) = (port.clone(), spaces.clone());
            thread::spawn(move || serve(n, client, &port, &spaces));
        }
    });
    // What plymouth-start.service's ExecStartPost= would have done, which
    // its drop-in leaves out: it ran in plymouthd's namespace, unrecorded.
    // Before anybody asks for a passphrase, which Plymouth answers with
    // NO_ANSWER while it shows nothing *(VM)*.
    run_plymouth(&port, &["show-splash".to_owned()], false);
    notify_ready();
    let root = port.clone();
    thread::spawn(move || {
        if let Err(e) = follow_pid_1(&root) {
            root.say(&format!("error following PID 1: {e:#}"));
        }
    });

    loop {
        let Some(command) = port.next_line() else {
            // xtask has gone: stay for systemd, and keep passing on.
            thread::sleep(Duration::from_secs(3600));
            continue;
        };
        let mut words = command.split('\t');
        match words.next() {
            Some("run") => {
                let arguments: Vec<String> = words.map(str::to_owned).collect();
                let port = port.clone();
                // It may wait for keys that xtask types meanwhile.
                thread::spawn(move || run_plymouth(&port, &arguments, true));
            }
            Some("release") => {
                let released = fs::create_dir_all("/run/mlem-vm").and_then(|()| fs::write(RELEASED, b""));
                match released {
                    Ok(()) => port.say("released"),
                    Err(e) => port.say(&format!("error release: {e}")),
                }
            }
            Some("journal") => {
                let out =
                    Command::new("journalctl").args(["--boot", "--output=short-monotonic", "--no-pager"]).output();
                for line in out.map(|out| String::from_utf8_lossy(&out.stdout).into_owned()).unwrap_or_default().lines()
                {
                    port.say(&format!("log {line}"));
                }
                port.say("logged");
            }
            _ => port.say(&format!("error no such command: {command}")),
        }
    }
}

/// The network namespaces: everybody's, and plymouthd's.
struct Spaces {
    ours: File,
    plymouth: File,
}

impl Spaces {
    fn find() -> Result<Self> {
        let pid = fs::read_to_string(PID_FILE).with_context(|| format!("reading {PID_FILE}"))?;
        let pid = pid.trim();
        let ours = File::open("/proc/self/ns/net").context("opening this process's network namespace")?;
        let plymouth = File::open(format!("/proc/{pid}/ns/net")).context("opening plymouthd's network namespace")?;
        let (a, b) = (rustix::fs::fstat(&ours)?, rustix::fs::fstat(&plymouth)?);
        if (a.st_dev, a.st_ino) == (b.st_dev, b.st_ino) {
            bail!("plymouthd (PID {pid}) shares this network namespace: its drop-in is missing");
        }
        Ok(Self { ours, plymouth })
    }

    /// A connection to plymouthd, from inside its namespace. The namespace
    /// is this thread's alone, and it goes back to ours after.
    fn connect(&self) -> io::Result<UnixStream> {
        rustix::thread::move_into_link_name_space(self.plymouth.as_fd(), Some(LinkNameSpaceType::Network))?;
        let address = SocketAddr::from_abstract_name(SOCKET)?;
        let connected = UnixStream::connect_addr(&address);
        rustix::thread::move_into_link_name_space(self.ours.as_fd(), Some(LinkNameSpaceType::Network))
            .expect("the thread can go back to the namespace it came from");
        connected
    }
}

fn ms() -> u128 {
    START.get_or_init(Instant::now).elapsed().as_millis()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// One connection: who made it, and everything that goes each way.
fn serve(n: u32, client: UnixStream, port: &Port, spaces: &Spaces) {
    let (pid, uid) = match rustix::net::sockopt::socket_peercred(&client) {
        Ok(cred) => (cred.pid.as_raw_nonzero().get(), cred.uid.as_raw()),
        Err(_) => (0, u32::MAX),
    };
    let cmdline = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    port.say(&format!("connection {n} {pid} {uid} {}", hex(&cmdline)));
    match spaces.connect() {
        Ok(plymouth) => pass_on(n, client, plymouth, port),
        Err(e) => {
            port.say(&format!("alone {n} {e}"));
            answer_alone(n, client, port);
        }
    }
    port.say(&format!("closed {n} {}", ms()));
}

fn pass_on(n: u32, client: UnixStream, plymouth: UnixStream, port: &Port) {
    let (answers, to_client) = match (plymouth.try_clone(), client.try_clone()) {
        (Ok(answers), Ok(to_client)) => (answers, to_client),
        _ => return,
    };
    let theirs = port.clone();
    let back = thread::spawn(move || copy(n, '<', answers, to_client, &theirs));
    copy(n, '>', client, plymouth, port);
    let _ = back.join();
}

/// Copies until `from` ends, then tells `to` that nothing more comes.
fn copy(n: u32, way: char, mut from: UnixStream, mut to: UnixStream, port: &Port) {
    let mut buffer = [0; 4096];
    loop {
        match from.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(len) => {
                port.say(&format!("{way} {n} {} {}", ms(), hex(&buffer[..len])));
                if to.write_all(&buffer[..len]).is_err() {
                    break;
                }
            }
        }
    }
    let _ = to.shutdown(Shutdown::Write);
}

/// After plymouthd has gone: what the client sends is kept, and nothing is
/// answered. The connection ends when the client has said nothing for a
/// moment, as it would if plymouthd had died with it open.
fn answer_alone(n: u32, mut client: UnixStream, port: &Port) {
    let _ = client.set_read_timeout(Some(Duration::from_millis(300)));
    let mut buffer = [0; 4096];
    while let Ok(len) = client.read(&mut buffer) {
        if len == 0 {
            break;
        }
        port.say(&format!("> {n} {} {}", ms(), hex(&buffer[..len])));
    }
}

/// Runs the `plymouth` command, recorded like everybody else.
fn run_plymouth(port: &Port, arguments: &[String], report: bool) {
    let out = Command::new("plymouth").args(arguments).output();
    if !report {
        return;
    }
    match out {
        Ok(out) => {
            let code = out.status.code().unwrap_or(-1);
            let printed = hex(&[out.stdout, out.stderr].concat());
            port.say(&format!("ran {code} {printed} {}", hex(arguments.join("\t").as_bytes())));
        }
        Err(e) => port.say(&format!("error run: {e}")),
    }
}

fn notify_ready() {
    let Some(path) = std::env::var_os("NOTIFY_SOCKET") else { return };
    if let Ok(socket) = UnixDatagram::unbound() {
        let _ = socket.send_to(b"READY=1", path);
    }
}

/// Waits for PID 1 to switch to the real root, and goes there too, as the
/// scenarios' agent does (tests/vm/scenarios).
fn follow_pid_1(port: &Port) -> Result<()> {
    let proc = File::open("/proc").context("opening /proc")?;
    while rustix::fs::statat(&proc, "1/root/etc/initrd-release", AtFlags::empty()).is_ok() {
        thread::sleep(Duration::from_millis(50));
    }
    thread::sleep(Duration::from_millis(200));
    let real = rustix::fs::openat(&proc, "1/root", OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?;
    rustix::process::fchdir(&real).context("going to the real root")?;
    std::os::unix::fs::chroot(".").context("making the real root this process's")?;
    std::env::set_current_dir("/")?;
    port.say("real-root");
    Ok(())
}
