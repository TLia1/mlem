//! Question 9: does systemd's PID 1 send its unit updates to Plymouth's
//! socket when `/run/plymouth/pid` is not there?
//!
//! The probe listens where `plymouthd` would (docs/design/compatibility.md,
//! "The socket"), answers every request with ACK, and counts who sent what.
//! As `plymouth-pid` it also writes the pid file, which turns systemd's
//! console agent off: nobody answers the passphrase prompt then.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::port::Port;

/// `PLY_BOOT_PROTOCOL_TRIMMED_ABSTRACT_SOCKET_PATH`.
const SOCKET: &[u8] = b"/org/freedesktop/plymouthd";
const ACK: u8 = 6;

/// Requests by (sender is PID 1, type byte), with a few of their arguments.
type Heard = BTreeMap<(bool, char), (usize, Vec<String>)>;

pub fn run(port: &Port, pid_file: bool) -> Result<()> {
    let listener =
        UnixListener::bind_addr(&SocketAddr::from_abstract_name(SOCKET)?).context("binding Plymouth's socket")?;
    if pid_file {
        std::fs::create_dir_all("/run/plymouth")?;
        std::fs::write("/run/plymouth/pid", format!("{}\n", std::process::id()))?;
    }
    crate::notify_ready();
    port.say(&format!(
        "fact listening on Plymouth's socket, {} /run/plymouth/pid",
        if pid_file { "with" } else { "without" }
    ));
    let heard: Arc<Mutex<Heard>> = Arc::default();
    let theirs = heard.clone();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let heard = theirs.clone();
            thread::spawn(move || {
                let from_pid1 = rustix::net::sockopt::socket_peercred(&stream)
                    .is_ok_and(|cred| cred.pid.as_raw_nonzero().get() == 1);
                let mut stream = stream;
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buffer = [0; 1024];
                while let Ok(len) = stream.read(&mut buffer) {
                    if len == 0 {
                        break;
                    }
                    let request = &buffer[..len];
                    let kind = char::from(request[0]);
                    // A type byte, then for most: 2, the length, the argument and a NUL.
                    let argument = request
                        .get(3..)
                        .map(|rest| String::from_utf8_lossy(rest).trim_end_matches('\0').replace('\0', " "));
                    let mut heard = heard.lock().unwrap_or_else(|e| e.into_inner());
                    let entry = heard.entry((from_pid1, kind)).or_default();
                    entry.0 += 1;
                    if let Some(argument) = argument
                        && entry.1.len() < 3
                    {
                        entry.1.push(argument);
                    }
                    drop(heard);
                    let _ = stream.write_all(&[ACK]);
                }
            });
        }
    });

    // Until the passphrase is asked for, and a little longer.
    let start = Instant::now();
    while !asked() && start.elapsed() < Duration::from_secs(60) {
        thread::sleep(Duration::from_millis(50));
    }
    thread::sleep(Duration::from_secs(3));
    report(port, &heard, "by the passphrase prompt");
    let agent = Command::new("systemctl")
        .args(["show", "systemd-ask-password-console.path", "systemd-ask-password-console.service"])
        .args(["--property=Id,ActiveState,ConditionResult"])
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().replace('\n', ", "))
        .unwrap_or_else(|e| format!("systemctl failed: {e}"));
    port.say(&format!("fact console agent: {agent}"));
    // If the boot goes on, PID 1 of the real root may say more.
    thread::sleep(Duration::from_secs(15));
    report(port, &heard, "15 s later");
    Ok(())
}

fn asked() -> bool {
    std::fs::read_dir("/run/systemd/ask-password")
        .is_ok_and(|dir| dir.flatten().any(|entry| entry.file_name().to_string_lossy().starts_with("ask.")))
        || !Path::new("/proc/1/root/etc/initrd-release").exists()
}

fn report(port: &Port, heard: &Mutex<Heard>, when: &str) {
    let heard = heard.lock().unwrap_or_else(|e| e.into_inner());
    if heard.is_empty() {
        port.say(&format!("fact requests {when}: none"));
    }
    for ((from_pid1, kind), (count, examples)) in heard.iter() {
        let from = if *from_pid1 { "PID 1" } else { "others" };
        port.say(&format!("fact requests {when}: {count} of type {kind:?} from {from}, such as {examples:?}"));
    }
}
