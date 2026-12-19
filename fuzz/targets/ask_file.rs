//! systemd's ask files, in /run/systemd/ask-password: whatever is in one,
//! nothing panics, and an answer can only go to a socket in that folder.

#![no_main]

use libfuzzer_sys::fuzz_target;
use mlem_core::ask;

fuzz_target!(|bytes: &[u8]| {
    let Ok(request) = ask::parse("ask.fuzz", bytes) else { return };
    let socket = &request.socket;
    assert!(!socket.is_empty() && !socket.contains('/') && socket != "." && socket != "..", "{socket:?}");
});
