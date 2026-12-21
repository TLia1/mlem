//! Mlem as a systemd password agent (docs/design/unlocking.md, "How systemd
//! asks"): it watches `/run/systemd/ask-password`, reads each `ask.*` file
//! there, and sends answers to the sockets they name.
//!
//! Everything goes through the folder's descriptor, opened once at the
//! start: after the switch to the real root, `/run` is the same mount, but
//! no absolute path leads to it from Mlem's old root.

use std::collections::BTreeMap;
use std::io;
use std::os::unix::fs::MetadataExt;

use mlem_core::Event;
use mlem_core::ask::{self, Request};
use mlem_core::secret::Passphrase;
use mlem_sys::Dir;
use mlem_sys::dir::Access;
use mlem_sys::inotify::{Change, Watch};

use crate::log::{info, warning};

/// The folder, under `/run`.
const FOLDER: &str = "systemd/ask-password";

#[derive(Debug)]
pub struct Agent {
    folder: Dir,
    pub watch: Watch,
    /// The requests that were reported, by file, with their sockets.
    known: BTreeMap<String, String>,
}

impl Agent {
    /// Watches the folder, which Mlem creates if systemd has not yet.
    pub fn new(run: &Dir) -> io::Result<Self> {
        Self::in_folder(run, FOLDER)
    }

    /// The same for the folder `name` in `base`: `mlemd --try`'s is in the
    /// folder that `mlem try` made, and only `mlem try` writes there.
    pub fn in_folder(base: &Dir, name: &str) -> io::Result<Self> {
        base.create_dirs(name, 0o755)?;
        let folder = base.dir(name)?;
        let watch = Watch::new(&folder)?;
        Ok(Self { folder, watch, known: BTreeMap::new() })
    }

    /// Every request there now, and those that went away unseen: at the
    /// start, and when the kernel lost changes.
    pub fn scan(&mut self) -> Vec<Event> {
        let names = match self.folder.names() {
            Ok(names) => names,
            Err(e) => {
                warning!("cannot list {}: {e}", ask::FOLDER);
                return Vec::new();
            }
        };
        let mut events = Vec::new();
        let gone: Vec<String> = self.known.keys().filter(|file| !names.contains(file)).cloned().collect();
        for file in gone {
            self.known.remove(&file);
            events.push(Event::Withdrawn { file });
        }
        for name in names.iter().filter(|name| name.starts_with("ask.")) {
            events.extend(self.read(name));
        }
        events
    }

    /// What changed in the folder since the last call.
    pub fn changes(&mut self) -> Vec<Event> {
        let changes = match self.watch.changes() {
            Ok(changes) => changes,
            Err(e) => {
                warning!("inotify on {}: {e}", ask::FOLDER);
                return Vec::new();
            }
        };
        let mut events = Vec::new();
        for change in changes {
            match change {
                Change::Written(name) if name.starts_with("ask.") => events.extend(self.read(&name)),
                Change::Gone(name) if self.known.remove(&name).is_some() => {
                    info!("request {name} has gone");
                    events.push(Event::Withdrawn { file: name });
                }
                Change::Overflow => {
                    warning!("inotify lost changes in {}: reading it again", ask::FOLDER);
                    events.extend(self.scan());
                }
                _ => {}
            }
        }
        events
    }

    /// The ask file of the request that this socket answers, for the log.
    pub fn file_of(&self, socket: &str) -> Option<&str> {
        self.known.iter().find(|(_, known)| *known == socket).map(|(file, _)| file.as_str())
    }

    /// Sends `+` and the passphrase to the request's socket, and nothing
    /// anywhere else. The caller wipes it after.
    pub fn answer(&self, socket: &str, passphrase: &Passphrase) -> io::Result<()> {
        self.folder.send_datagram(socket, passphrase.answer())
    }

    /// Reads one ask file: a regular file of root's, of at most 16 KiB.
    fn read(&mut self, name: &str) -> Option<Event> {
        match self.request(name) {
            Ok(request) => {
                info!(
                    "request {name} from PID {}: {:?}, {:?}{}{}",
                    request.pid.map_or_else(|| "?".to_owned(), |pid| pid.to_string()),
                    request.message,
                    request.kind,
                    if request.id.is_empty() { String::new() } else { format!(", id {}", request.id) },
                    if request.echo { ", echo" } else { "" },
                );
                self.known.insert(name.to_owned(), request.socket.clone());
                Some(Event::Asked(request))
            }
            // Removed before it could be read: its Gone comes next.
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => {
                warning!("request {name} is ignored: {e}");
                None
            }
        }
    }

    fn request(&self, name: &str) -> io::Result<Request> {
        let file = self.folder.file(name, Access::Read)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "it is not a regular file"));
        }
        if metadata.uid() != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("it belongs to UID {}", metadata.uid()),
            ));
        }
        if metadata.len() > ask::LIMIT as u64 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("it has {} bytes", metadata.len())));
        }
        let bytes = mlem_sys::dir::read_at_most(&file, ask::LIMIT)?;
        ask::parse(name, &bytes).map_err(|problem| io::Error::new(io::ErrorKind::InvalidData, problem.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The folder in a temporary `/run`, written as systemd writes it.
    #[test]
    fn sees_requests_come_and_go() {
        let run = std::env::temp_dir().join(format!("mlemd-agent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&run);
        std::fs::create_dir_all(&run).unwrap();
        let mut agent = Agent::new(&Dir::open(run.to_str().unwrap()).unwrap()).unwrap();
        let folder = run.join(FOLDER);
        assert_eq!(agent.scan(), []);

        let ask =
            "[Ask]\nPID=1\nSocket=/run/systemd/ask-password/sck.1\nMessage=Please enter passphrase for disk root:\n";
        // As systemd does: a temporary name, then the real one.
        std::fs::write(folder.join("tmp.1"), ask).unwrap();
        std::fs::rename(folder.join("tmp.1"), folder.join("ask.1")).unwrap();
        let events = agent.changes();
        let uid = std::fs::metadata(&folder).unwrap().uid();
        if uid == 0 {
            assert!(matches!(&events[..], [Event::Asked(request)] if request.target.as_deref() == Some("root")));
            std::fs::remove_file(folder.join("ask.1")).unwrap();
            assert_eq!(agent.changes(), [Event::Withdrawn { file: "ask.1".into() }]);
        } else {
            // Not root's: ignored, as a request from anybody else would be.
            assert_eq!(events, []);
        }
        std::fs::remove_dir_all(&run).unwrap();
    }
}
