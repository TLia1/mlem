//! Plymouth's command (docs/design/compatibility.md, "The `plymouth`
//! command"): `/usr/bin/plymouth` is a link to `mlem`, which takes
//! Plymouth's options when it is called by that name. The options and what
//! each sends are `mlem_core::plymouth::client`'s; this is the socket, the
//! shell and the terminal around them.

use std::io::{self, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::process::{Command, ExitCode, Stdio};

use mlem_core::plymouth::client::{self, Invocation, Run};
use mlem_core::plymouth::{self, Request};

/// `plymouth` with these arguments.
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

/// `mlem quit`: as `plymouth quit`, after `after` seconds.
pub fn quit(retain: bool, after: u64) -> ExitCode {
    std::thread::sleep(std::time::Duration::from_secs(after));
    let run = Run { steps: vec![client::Step::Send(Request::Quit { retain })], wait: false };
    let status = client::run(&run, &mut System);
    if status != 0 {
        eprintln!("mlem quit: mlemd is not running, or did not answer");
    }
    ExitCode::from(status)
}

/// `mlem wait`: as `plymouth --wait`.
pub fn wait() -> ExitCode {
    ExitCode::from(client::run(&Run { steps: Vec::new(), wait: true }, &mut System))
}

/// The socket, `/bin/sh` and standard output.
#[derive(Debug)]
struct System;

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
