//! What the renderer gives up before it reads a theme
//! (docs/design/security.md, "The renderer's sandbox").
//!
//! A theme is no program, but Slint, the fonts and the decoders of pictures
//! are a lot of code, and they read what others have made. The renderer
//! unpacks the theme into a `tmpfs` of its own, becomes a user of its own,
//! and then may read that folder, its socket and its memory files, and
//! nothing else.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use landlock::{
    ABI, Access, AccessFs, AccessNet, Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetError, RulesetStatus, Scope,
    path_beneath_rules,
};
use mlem_core::bundle::{INDEX_LIMIT, Index, names};
use mlem_core::config::is_theme_name;
use mlem_core::config::theme::is_inside;
use mlem_sys::filter::{self, Call};
use mlem_sys::sandbox;

/// Where the `tmpfs` goes. `/run` is there in every initramfs, and the
/// renderer's own mount hides the real one from it.
const MOUNT: &std::ffi::CStr = c"/run";
const THEMES: &str = "/run/themes";

/// The most a theme may unpack to.
const MOST_BYTES: u64 = mlem_core::config::theme::MOST_BYTES;

/// What the renderer still does once the theme is loaded: draw into memory
/// it has, talk over the socket it has, wait, and read the theme's pictures
/// that Slint loads as they are first drawn. What is missing matters more:
/// starting a program, opening a socket, looking into other processes,
/// mounting, and all that only root may do.
const CALLS: &[Call] = &[
    // Memory.
    Call::any(libc::SYS_brk),
    Call::any(libc::SYS_madvise),
    Call::any(libc::SYS_membarrier),
    Call::any(libc::SYS_mmap),
    Call::any(libc::SYS_mprotect),
    Call::any(libc::SYS_mremap),
    Call::any(libc::SYS_munmap),
    // Files: only the theme's, which is landlock's business.
    Call::any(libc::SYS_close),
    Call::any(libc::SYS_close_range),
    Call::any(libc::SYS_dup),
    Call::any(libc::SYS_dup3),
    Call::any(libc::SYS_fcntl),
    Call::any(libc::SYS_fstat),
    Call::any(libc::SYS_getdents64),
    Call::only(libc::SYS_ioctl, &[(1, libc::FIONBIO as u32)]),
    Call::only(libc::SYS_ioctl, &[(1, libc::TCGETS as u32)]),
    Call::any(libc::SYS_lseek),
    Call::any(libc::SYS_newfstatat),
    Call::any(libc::SYS_openat),
    Call::any(libc::SYS_pread64),
    Call::any(libc::SYS_read),
    Call::any(libc::SYS_readlinkat),
    Call::any(libc::SYS_readv),
    Call::any(libc::SYS_statx),
    // The log, on standard error.
    Call::any(libc::SYS_write),
    Call::any(libc::SYS_writev),
    // Waiting.
    Call::any(libc::SYS_clock_nanosleep),
    Call::any(libc::SYS_nanosleep),
    Call::any(libc::SYS_ppoll),
    // The socket it has.
    Call::any(libc::SYS_recvfrom),
    Call::any(libc::SYS_recvmsg),
    Call::any(libc::SYS_sendmsg),
    Call::any(libc::SYS_sendto),
    Call::any(libc::SYS_getsockopt),
    // Threads and signals. Without `execve` another process can only be one
    // more of this one.
    Call::any(libc::SYS_clone),
    Call::any(libc::SYS_clone3),
    Call::any(libc::SYS_exit),
    Call::any(libc::SYS_exit_group),
    Call::any(libc::SYS_futex),
    Call::only(libc::SYS_prctl, &[(0, libc::PR_SET_NAME as u32)]),
    Call::only(libc::SYS_prctl, &[(0, libc::PR_SET_VMA as u32)]),
    Call::any(libc::SYS_restart_syscall),
    Call::any(libc::SYS_rseq),
    Call::any(libc::SYS_rt_sigaction),
    Call::any(libc::SYS_rt_sigprocmask),
    Call::any(libc::SYS_rt_sigreturn),
    Call::any(libc::SYS_sched_getaffinity),
    Call::any(libc::SYS_sched_yield),
    Call::any(libc::SYS_set_robust_list),
    Call::any(libc::SYS_sigaltstack),
    // A panic ends the process with a signal to itself.
    Call::any(libc::SYS_tgkill),
    // What it may know about itself.
    Call::any(libc::SYS_clock_getres),
    Call::any(libc::SYS_clock_gettime),
    Call::any(libc::SYS_getpid),
    Call::any(libc::SYS_getppid),
    Call::any(libc::SYS_getrandom),
    Call::any(libc::SYS_gettid),
    Call::any(libc::SYS_gettimeofday),
    Call::only(libc::SYS_prlimit64, &[(0, 0)]),
];

/// The older names that some of these have on PCs.
#[cfg(target_arch = "x86_64")]
const OLD_CALLS: &[Call] = &[
    Call::any(libc::SYS_dup2),
    Call::any(libc::SYS_getrlimit),
    Call::any(libc::SYS_open),
    Call::any(libc::SYS_poll),
    Call::any(libc::SYS_readlink),
    Call::any(libc::SYS_stat),
    Call::any(libc::SYS_lstat),
    Call::any(libc::SYS_time),
];
#[cfg(not(target_arch = "x86_64"))]
const OLD_CALLS: &[Call] = &[];

/// The newest kernel features that this asks for. An older kernel leaves out
/// what it does not know.
const NEWEST: ABI = ABI::V6;

/// What the renderer takes from the bundle.
pub struct Unpacked {
    /// The theme's folder; None for the built-in theme.
    pub folder: Option<PathBuf>,
    /// The language of its texts, as `/etc/locale.conf` names it. Empty for
    /// English.
    pub language: String,
}

/// Unpacks the theme `name` from the bundle, if it has it, and closes the
/// sandbox around it. Without a way to unpack it, the built-in theme is
/// used: a theme of its own is not worth a renderer without a sandbox.
pub fn enter(bundle: File, name: &str) -> io::Result<Unpacked> {
    sandbox::own_mounts()?;
    sandbox::mount_tmpfs(MOUNT, MOST_BYTES as usize + (1 << 20))?;
    let unpacked = unpack(&bundle, name)?;
    let folder = unpacked.folder.as_ref();
    drop(bundle);
    sandbox::read_only(MOUNT)?;
    if sandbox::is_root() {
        sandbox::become_user(sandbox::RENDERER_ID)?;
    }
    // The theme's own folder and those of the themes it extends, beside it.
    match restrict(folder.as_ref().map(|_| Path::new(THEMES))) {
        Ok(RulesetStatus::FullyEnforced) => {}
        Ok(RulesetStatus::PartiallyEnforced) => crate::log(4, "this kernel knows only a part of landlock"),
        Ok(RulesetStatus::NotEnforced) => crate::log(4, "this kernel has no landlock: files are not restricted"),
        Err(e) => crate::log(4, &format!("landlock failed: {e}")),
    }
    Ok(unpacked)
}

/// The list of system calls. After the theme is loaded, before its first
/// frame: no theme code runs without it.
pub fn allow_only() -> io::Result<()> {
    filter::allow_only(&[CALLS, OLD_CALLS].concat())
}

/// Writes the theme's entries of the bundle into the `tmpfs`, with those of
/// the themes it extends beside it, and reads the language.
fn unpack(bundle: &File, name: &str) -> io::Result<Unpacked> {
    let size = bundle.metadata()?.len();
    // mlemd found no bundle: the theme is the built-in one, in English.
    if size == 0 {
        return Ok(Unpacked { folder: None, language: String::new() });
    }
    let mut head = vec![0; INDEX_LIMIT.min(size as usize)];
    bundle.read_exact_at(&mut head, 0)?;
    let index = Index::parse(&head, size).map_err(|problem| io::Error::other(problem.to_string()))?;
    let language = language(bundle, &index)?;
    let own = format!("{}{name}/", names::THEMES);
    if !index.entries.iter().any(|entry| entry.name.starts_with(&own)) {
        return Ok(Unpacked { folder: None, language });
    }
    let entries: Vec<_> = index.entries.iter().filter(|entry| entry.name.starts_with(names::THEMES)).collect();
    let total: u64 = entries.iter().map(|entry| entry.length).sum();
    if total > MOST_BYTES {
        return Err(io::Error::other(format!("the theme is larger than {} MB", MOST_BYTES >> 20)));
    }
    for entry in entries {
        let path = &entry.name[names::THEMES.len()..];
        let is_named = path.split_once('/').is_some_and(|(theme, _)| is_theme_name(theme));
        if !is_inside(path) || !is_named {
            return Err(io::Error::other(format!("{:?} is not in a theme's folder", entry.name)));
        }
        let target = Path::new(THEMES).join(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut data = vec![0; entry.length as usize];
        bundle.read_exact_at(&mut data, entry.offset)?;
        fs::write(target, data)?;
    }
    Ok(Unpacked { folder: Some(Path::new(THEMES).join(name)), language })
}

/// The bundle's language, as `/etc/locale.conf` names it. Empty without one.
fn language(bundle: &File, index: &Index) -> io::Result<String> {
    match index.entries.iter().find(|entry| entry.name == names::LANGUAGE) {
        // A name such as `fr_FR.UTF-8`: anything longer is not one.
        Some(entry) if entry.length <= 64 => {
            let mut data = vec![0; entry.length as usize];
            bundle.read_exact_at(&mut data, entry.offset)?;
            Ok(String::from_utf8(data).unwrap_or_default())
        }
        _ => Ok(String::new()),
    }
}

fn restrict(theme: Option<&Path>) -> Result<RulesetStatus, RulesetError> {
    let read = AccessFs::ReadFile | AccessFs::ReadDir;
    let status = Ruleset::default()
        .handle_access(AccessFs::from_all(NEWEST))?
        .handle_access(AccessNet::from_all(NEWEST))?
        .scope(Scope::from_all(NEWEST))?
        .create()?
        .add_rules(path_beneath_rules(theme, read))?
        .restrict_self()?;
    Ok(status.ruleset)
}

#[cfg(test)]
mod tests {
    use std::net::{TcpListener, TcpStream};
    use std::process::Command;
    use std::thread;

    use super::*;

    /// In a thread of its own, since there is no way back.
    #[test]
    fn only_the_theme_can_be_read() {
        let theme = std::env::temp_dir().join(format!("mlem-renderer-sandbox-{}", std::process::id()));
        fs::create_dir_all(&theme).unwrap();
        fs::write(theme.join("theme.slint"), "x").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let folder = theme.clone();
        let inside = thread::spawn(move || {
            let status = restrict(Some(&folder)).unwrap();
            if status == RulesetStatus::NotEnforced {
                eprintln!("this kernel has no landlock, so nothing is tested");
                return;
            }
            assert_eq!(fs::read_to_string(folder.join("theme.slint")).unwrap(), "x");
            for file in [
                "/etc/passwd",
                "/proc/self/environ",
                "/usr/share/fonts",
                concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"),
            ] {
                assert!(fs::read(file).is_err(), "{file} can be read");
            }
            assert!(fs::read_dir("/").is_err(), "/ can be listed");
            assert!(fs::write(folder.join("theme.slint"), "y").is_err(), "the theme can be changed");
            assert!(Command::new("/usr/bin/true").status().is_err(), "a program can be started");
            if status == RulesetStatus::FullyEnforced {
                assert!(TcpStream::connect(address).is_err(), "there is a network");
            }
        });
        inside.join().unwrap();
        fs::remove_dir_all(theme).unwrap();
    }

    #[test]
    fn the_language_comes_from_the_bundle() {
        let file = std::env::temp_dir().join(format!("mlem-renderer-bundle-{}", std::process::id()));
        let read = |entries: &[(&str, &[u8])]| {
            let bytes = mlem_core::bundle::write(entries);
            fs::write(&file, &bytes).unwrap();
            let index = Index::parse(&bytes, bytes.len() as u64).unwrap();
            language(&File::open(&file).unwrap(), &index).unwrap()
        };
        assert_eq!(read(&[(names::SETTINGS, b""), (names::LANGUAGE, b"fr_FR.UTF-8")]), "fr_FR.UTF-8");
        assert_eq!(read(&[(names::SETTINGS, b"")]), "");
        assert_eq!(read(&[(names::LANGUAGE, &[b'x'; 65])]), "", "no language has such a name");
        fs::remove_file(&file).unwrap();
    }

    #[test]
    fn what_a_renderer_never_does_is_impossible() {
        let inside = thread::spawn(|| {
            allow_only().unwrap();
            let refused = Some(libc::ENOSYS);
            assert_eq!(Command::new("/usr/bin/true").status().unwrap_err().raw_os_error(), refused);
            assert_eq!(std::os::unix::net::UnixDatagram::unbound().unwrap_err().raw_os_error(), refused);
            assert_eq!(TcpListener::bind("127.0.0.1:0").unwrap_err().raw_os_error(), refused);
            // What it does do.
            assert_eq!(thread::spawn(|| 1).join().unwrap(), 1);
            assert!(fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).is_ok());
        });
        inside.join().unwrap();
    }
}
