//! `mlem try [THEME]`: the real `mlemd` on a VT that nobody uses, and a boot
//! that this plays to it, for what only a real screen shows
//! (docs/design/themes.md, "Previewing").
//!
//! It plays the boot through what a real one uses: units on Plymouth's
//! protocol, and a disk's question as systemd-cryptsetup writes it. Only
//! the places are its own: `mlemd --try` listens on a socket of its own,
//! and reads its bundle and the question from a folder in `/run` that only
//! root can reach. The system's splash, its `plymouth` commands and its
//! password agents have nothing to do with it, and nothing of it stays.
//!
//! The passphrase `wrong` is refused, as in `mlem-preview`, and any other
//! opens the disk. What is typed is compared with that, and wiped.

use std::fs::{self, DirBuilder, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::net::{SocketAddr, UnixDatagram, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use mlem_core::config::is_theme_name;
use mlem_core::config::theme::{DEFAULT, PLAIN, THEMES};
use mlem_core::plymouth::client;
use mlem_core::plymouth::{Request, TRY_SOCKET};
use zeroize::Zeroizing;

use crate::bundle::{self, Catnip, Instead};

/// `mlem try`'s folder: the bundle, `ask-password`, and the PID of its `mlemd`.
const FOLDER: &str = "/run/mlem-try";
/// Where the package puts `mlemd`, if it is not beside `mlem`.
const MLEMD: &str = "/usr/lib/mlem/mlemd";
/// What a disk's question says, as systemd-cryptsetup says it.
const QUESTION: &str = "Please enter passphrase for disk try:";
/// Refused, as in `mlem-preview`.
const WRONG: &[u8] = b"wrong";
/// How long the question waits for an answer.
const ANSWER_WITHIN: Duration = Duration::from_secs(120);
/// How long `mlemd` has to listen, once started: it switches VTs first.
const LISTEN_WITHIN: Duration = Duration::from_secs(10);
/// Units of the initramfs, before the question, and of the real root after
/// it, as PID 1 announces them.
const BEFORE: [&str; 5] = [
    "systemd-journald.service",
    "systemd-udevd.service",
    "systemd-udev-trigger.service",
    "systemd-vconsole-setup.service",
    "systemd-tmpfiles-setup-dev.service",
];
const AFTER: [&str; 6] = [
    "systemd-cryptsetup@try.service",
    "sysroot.mount",
    "initrd-switch-root.service",
    "systemd-tmpfiles-setup.service",
    "systemd-logind.service",
    "systemd-user-sessions.service",
];
/// Between two units.
const STEP: Duration = Duration::from_millis(400);
/// How long `mlemd` may take to answer a request on its socket.
const ANSWER_LIMIT: Duration = Duration::from_secs(5);

pub fn run(theme: Option<&str>) -> ExitCode {
    match try_out(theme) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("mlem try: {e}");
            ExitCode::FAILURE
        }
    }
}

fn try_out(theme: Option<&str>) -> io::Result<()> {
    if !is_root() {
        return Err(io::Error::other("only root can: sudo mlem try"));
    }
    let instead = theme.map(instead).transpose()?;
    let folder = Path::new(FOLDER);
    claim(folder)?;
    let result = (|| {
        let made = bundle::make_with(
            Path::new("/"),
            &Catnip { catnipctl: "catnipctl".to_owned(), esp: None },
            instead.as_ref(),
        );
        for note in &made.notes {
            eprintln!("mlem try: {note}");
        }
        private_file(&folder.join("bundle"))?.write_all(&made.bytes)?;
        let mut mlemd = Command::new(mlemd())
            .arg("--try")
            .arg(folder)
            .env_remove("NOTIFY_SOCKET")
            .env_remove("WATCHDOG_USEC")
            .env_remove("WATCHDOG_PID")
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        fs::write(folder.join("pid"), mlemd.id().to_string())?;
        let (relayed, all_said) = mpsc::channel();
        if let Some(said) = mlemd.stderr.take() {
            thread::spawn(move || {
                relay(said);
                let _ = relayed.send(());
            });
        }
        eprintln!("mlem try: on a VT of its own; Ctrl+Alt+Backspace ends it");
        let played = play(&mut mlemd, folder);
        let ended = finish(&mut mlemd)?;
        // Its renderer has the same pipe, and may outlive it a moment.
        let _ = all_said.recv_timeout(Duration::from_secs(1));
        played?;
        if ended.success() { Ok(()) } else { Err(io::Error::other(format!("mlemd ended with {ended}"))) }
    })();
    let _ = fs::remove_dir_all(folder);
    result
}

/// The theme named on the command line: a folder if it looks like one, as
/// for a program in a shell; else an installed theme.
fn instead(text: &str) -> io::Result<Instead> {
    if !text.contains('/') && text != "." {
        let installed = THEMES.iter().any(|place| Path::new(place).join(text).is_dir());
        if !is_theme_name(text) || !(installed || text == DEFAULT || text == PLAIN) {
            return Err(io::Error::other(format!("there is no theme called {text} in {}", THEMES.join(" or "))));
        }
        return Ok(Instead { name: text.to_owned(), folder: None });
    }
    let folder = Path::new(text).canonicalize().map_err(|e| io::Error::other(format!("{text}: {e}")))?;
    let name = folder.file_name().and_then(|name| name.to_str()).unwrap_or_default().to_owned();
    if !folder.is_dir() || !is_theme_name(&name) {
        return Err(io::Error::other(format!("{text} is no theme's folder")));
    }
    Ok(Instead { name, folder: Some(folder) })
}

/// Makes the folder, which only root can reach. One that another `mlem
/// try` left is taken over if its `mlemd` is gone.
fn claim(folder: &Path) -> io::Result<()> {
    if folder.exists() {
        let pid = fs::read_to_string(folder.join("pid")).unwrap_or_default();
        if !pid.trim().is_empty() && Path::new("/proc").join(pid.trim()).exists() {
            return Err(io::Error::other(format!("another mlem try is running, with mlemd {}", pid.trim())));
        }
        fs::remove_dir_all(folder)?;
    }
    DirBuilder::new().mode(0o700).create(folder)?;
    DirBuilder::new().mode(0o700).create(folder.join("ask-password"))
}

fn private_file(path: &Path) -> io::Result<File> {
    File::options().write(true).create_new(true).mode(0o600).open(path)
}

/// `mlemd` beside this `mlem`, as in a build, or the package's.
fn mlemd() -> PathBuf {
    let beside = std::env::current_exe().ok().map(|exe| exe.with_file_name("mlemd"));
    beside.filter(|path| path.is_file()).unwrap_or_else(|| PathBuf::from(MLEMD))
}

/// Root's, as `sudo` makes it.
fn is_root() -> bool {
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    let uid = status.lines().find_map(|line| line.strip_prefix("Uid:"));
    uid.and_then(|ids| ids.split_whitespace().nth(1)).is_some_and(|effective| effective == "0")
}

/// What `mlemd` writes for the journal, as it comes, without its debug
/// lines and with a name instead of the priority: what a theme gets wrong
/// is in it.
fn relay(said: impl Read) {
    for line in BufReader::new(said).lines().map_while(Result::ok) {
        let (priority, text) = match line.strip_prefix('<').and_then(|rest| rest.split_once('>')) {
            Some((priority, text)) => (priority.parse().unwrap_or(6), text),
            None => (6, line.as_str()),
        };
        let level = match priority {
            0..=3 => "error: ",
            4 => "warning: ",
            5 | 6 => "",
            _ => continue,
        };
        eprintln!("mlemd: {level}{text}");
    }
}

/// The boot: units, the disk's question until it is answered with
/// anything but `wrong`, more units, and `quit`. It stops when `mlemd`
/// does, as after Ctrl+Alt+Backspace.
fn play(mlemd: &mut Child, folder: &Path) -> io::Result<()> {
    let Some(mut socket) = connect(mlemd)? else { return Ok(()) };
    let mut tell = |request: Request| client::send(&mut socket, &request).map(drop);
    tell(Request::ShowMessage("mlem try: Ctrl+Alt+Backspace ends it".to_owned()))?;
    for unit in BEFORE {
        if !wait(mlemd, STEP) {
            return Ok(());
        }
        tell(Request::Update(unit.to_owned()))?;
    }
    // systemd hides its messages with an empty one.
    tell(Request::ShowMessage(String::new()))?;
    if !ask(mlemd, folder)? {
        return Ok(());
    }
    for unit in AFTER {
        if !wait(mlemd, STEP) {
            return Ok(());
        }
        tell(Request::Update(unit.to_owned()))?;
    }
    if wait(mlemd, STEP) {
        tell(Request::Quit { retain: false })?;
    }
    Ok(())
}

/// The connection to `mlemd`'s socket, once it listens. None if it ended
/// first.
fn connect(mlemd: &mut Child) -> io::Result<Option<UnixStream>> {
    let address = SocketAddr::from_abstract_name(TRY_SOCKET)?;
    let deadline = Instant::now() + LISTEN_WITHIN;
    loop {
        match UnixStream::connect_addr(&address) {
            Ok(stream) => {
                // It answers at once; one that does not is stuck.
                stream.set_read_timeout(Some(ANSWER_LIMIT))?;
                return Ok(Some(stream));
            }
            Err(_) if Instant::now() < deadline => {
                if !wait(mlemd, Duration::from_millis(50)) {
                    return Ok(None);
                }
            }
            Err(e) => return Err(io::Error::other(format!("mlemd does not listen: {e}"))),
        }
    }
}

/// The disk's question, as systemd-cryptsetup asks it, again after `wrong`.
/// False if `mlemd` ended, or nobody answered in time.
fn ask(mlemd: &mut Child, folder: &Path) -> io::Result<bool> {
    let asks = folder.join("ask-password");
    // The names systemd gives them; the socket is in this folder, not in
    // systemd's, which is where `mlemd --try` sends the answer.
    let socket_path = asks.join("sck.mlem-try");
    let socket = UnixDatagram::bind(&socket_path)?;
    socket.set_read_timeout(Some(Duration::from_millis(100)))?;
    let file = format!(
        "[Ask]\nPID={}\nSocket=/run/systemd/ask-password/sck.mlem-try\nAcceptCached=0\nEcho=0\nNotAfter=0\n\
         Id=cryptsetup:/dev/disk/by-uuid/mlem-try\nMessage={QUESTION}\n",
        std::process::id()
    );
    let ask_file = asks.join("ask.mlem-try");
    loop {
        // As systemd does: written under another name, then renamed.
        fs::write(asks.join("tmp.mlem-try"), &file)?;
        fs::rename(asks.join("tmp.mlem-try"), &ask_file)?;
        let answer = answer(mlemd, &socket)?;
        fs::remove_file(&ask_file)?;
        let Some(is_wrong) = answer else { return Ok(false) };
        // As long as cryptsetup takes to try it.
        if !wait(mlemd, Duration::from_secs(1)) {
            return Ok(false);
        }
        if !is_wrong {
            return Ok(true);
        }
    }
}

/// Whether the answer was `wrong`. None if `mlemd` ended, or nobody
/// answered in time.
fn answer(mlemd: &mut Child, socket: &UnixDatagram) -> io::Result<Option<bool>> {
    let deadline = Instant::now() + ANSWER_WITHIN;
    let mut buffer = Zeroizing::new([0u8; 1024]);
    while Instant::now() < deadline {
        match socket.recv(&mut *buffer) {
            Ok(len) => {
                let answer = &buffer[..len];
                // `+` and what was typed, or `-` for none.
                return Ok(Some(answer.strip_prefix(b"+") == Some(WRONG)));
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                if !wait(mlemd, Duration::ZERO) {
                    return Ok(None);
                }
            }
            Err(e) => return Err(e),
        }
    }
    eprintln!("mlem try: nobody answered in {} s", ANSWER_WITHIN.as_secs());
    Ok(None)
}

/// Waits so long, or until `mlemd` ends. Whether it still runs.
fn wait(mlemd: &mut Child, time: Duration) -> bool {
    let deadline = Instant::now() + time;
    loop {
        if !matches!(mlemd.try_wait(), Ok(None)) {
            return false;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        thread::sleep(left.min(Duration::from_millis(50)));
    }
}

/// `mlemd` leaves at `quit`, and puts the VT that was in front back. One
/// that does not within 10 s is ended.
fn finish(mlemd: &mut Child) -> io::Result<std::process::ExitStatus> {
    if wait(mlemd, Duration::from_secs(10)) {
        eprintln!("mlem try: mlemd did not leave: it is ended");
        Command::new("kill").arg("-TERM").arg(mlemd.id().to_string()).status()?;
        if wait(mlemd, Duration::from_secs(3)) {
            mlemd.kill()?;
        }
    }
    mlemd.wait()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_theme_is_named_or_a_folder() {
        assert_eq!(instead("default").unwrap().folder, None);
        assert!(instead("no such theme").is_err());
        let rise = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../themes/rise");
        let named = instead(rise.to_str().unwrap()).unwrap();
        assert_eq!((named.name.as_str(), named.folder.is_some()), ("rise", true));
        assert!(instead("/").is_err());
    }
}
