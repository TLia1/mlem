//! What the renderer does before it reads a theme
//! (docs/design/security.md, "The renderer's sandbox"): a mount namespace of
//! its own with a small `tmpfs`, and a user of its own. Landlock and the
//! list of system calls come after, in `mlem-renderer`.

use std::ffi::CStr;
use std::io;

use crate::check;

/// The renderer's user and group, which need no entry in `/etc/passwd`:
/// nothing else runs as them.
pub const RENDERER_ID: u32 = 61_874;

/// Killed when the process that started it ends, unless that has happened.
pub fn die_with_parent(parent: u32) -> io::Result<()> {
    // SAFETY: asks the kernel to send SIGKILL when the parent ends.
    check(unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) })?;
    if rustix::process::getppid().is_none_or(|pid| pid.as_raw_nonzero().get() as u32 != parent) {
        return Err(io::Error::other("the parent has gone"));
    }
    Ok(())
}

/// Not ended by `SIGTERM` or `SIGHUP`. Just before the switch to the real
/// root, PID 1 sends them to every process but root's whose `argv[0]`
/// starts with `@` *(VM)*, and the renderer is not root. `mlemd` ends it
/// with `SIGKILL`, and so does the kernel when `mlemd` ends.
pub fn ignore_termination() -> io::Result<()> {
    for signal in [libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: SIG_IGN is no handler: no code of this process runs for it.
        if unsafe { libc::signal(signal, libc::SIG_IGN) } == libc::SIG_ERR {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

pub fn is_root() -> bool {
    rustix::process::geteuid().is_root()
}

/// Mounts of its own, which nobody else sees. Root needs only a mount
/// namespace; anybody else, in a test or the previewer, gets a user
/// namespace too, where it is root of its own mounts.
pub fn own_mounts() -> io::Result<()> {
    let (uid, gid) = (rustix::process::getuid().as_raw(), rustix::process::getgid().as_raw());
    let root = is_root();
    let flags = if root { libc::CLONE_NEWNS } else { libc::CLONE_NEWNS | libc::CLONE_NEWUSER };
    // SAFETY: changes the namespaces of this thread, which is the only one.
    check(unsafe { libc::unshare(flags) })?;
    if !root {
        std::fs::write("/proc/self/setgroups", "deny")?;
        std::fs::write("/proc/self/uid_map", format!("{uid} {uid} 1"))?;
        std::fs::write("/proc/self/gid_map", format!("{gid} {gid} 1"))?;
    }
    // Nothing mounted here is seen outside, and nothing outside comes in.
    mount(None, c"/", None, libc::MS_REC | libc::MS_PRIVATE, None)
}

/// A new `tmpfs` of at most `bytes` at `target`, which only root can write to.
pub fn mount_tmpfs(target: &CStr, bytes: usize) -> io::Result<()> {
    let options = std::ffi::CString::new(format!("size={bytes},mode=0755")).map_err(io::Error::other)?;
    let flags = libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC;
    mount(Some(c"mlem-renderer"), target, Some(c"tmpfs"), flags, Some(&options))
}

/// Nothing can be written there from now on.
pub fn read_only(target: &CStr) -> io::Result<()> {
    let flags = libc::MS_REMOUNT | libc::MS_BIND | libc::MS_RDONLY | libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC;
    mount(None, target, None, flags, None)
}

/// Becomes `id`, user and group, with no other groups, and checks that
/// there is no way back.
pub fn become_user(id: u32) -> io::Result<()> {
    // SAFETY: no groups at all.
    check(unsafe { libc::setgroups(0, std::ptr::null()) })?;
    // SAFETY: changes this thread's IDs, and it is the only thread.
    check(unsafe { libc::setresgid(id, id, id) })?;
    // SAFETY: as above.
    check(unsafe { libc::setresuid(id, id, id) })?;
    // SAFETY: as above; it has to fail.
    if unsafe { libc::setuid(0) } == 0 {
        return Err(io::Error::other("root could be had back"));
    }
    Ok(())
}

fn mount(
    source: Option<&CStr>,
    target: &CStr,
    kind: Option<&CStr>,
    flags: libc::c_ulong,
    data: Option<&CStr>,
) -> io::Result<()> {
    let pointer = |text: Option<&CStr>| text.map_or(std::ptr::null(), CStr::as_ptr);
    // SAFETY: every pointer is null or a C string that lives through the call.
    check(unsafe { libc::mount(pointer(source), target.as_ptr(), pointer(kind), flags, pointer(data).cast()) })?;
    Ok(())
}
