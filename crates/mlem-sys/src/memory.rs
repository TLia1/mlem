//! Memory that holds a passphrase: locked, so that it never reaches swap,
//! and left out of core dumps (docs/design/security.md, "Hygiene").

use std::io;

use rustix::mm::Advice;
use rustix::process::DumpableBehavior;

/// Locks the pages under `bytes` into memory and keeps them out of core
/// dumps. They stay locked until the process ends.
pub fn lock(bytes: &mut [u8]) -> io::Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    // Whole pages: the kernel takes page-aligned ranges for `madvise`.
    let page = rustix::param::page_size();
    let start = bytes.as_mut_ptr() as usize;
    let first = start - start % page;
    let end = (start + bytes.len()).next_multiple_of(page);
    let pages = first as *mut std::ffi::c_void;
    // SAFETY: the range covers memory this process owns (the pages that
    // hold `bytes`); locking changes nothing in it.
    unsafe { rustix::mm::mlock(pages, end - first) }?;
    // SAFETY: as above; `DONTDUMP` only leaves the pages out of core dumps.
    unsafe { rustix::mm::madvise(pages, end - first, Advice::LinuxDontDump) }?;
    Ok(())
}

/// No core dumps of this process, and no `ptrace` by anyone but root.
pub fn not_dumpable() -> io::Result<()> {
    Ok(rustix::process::set_dumpable_behavior(DumpableBehavior::NotDumpable)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locks_what_it_is_given() {
        let mut secret = Box::new([0u8; 1024]);
        // A normal user may lock a little: RLIMIT_MEMLOCK is 8 MiB on most systems.
        lock(&mut secret[..]).unwrap();
        lock(&mut []).unwrap();
    }
}
