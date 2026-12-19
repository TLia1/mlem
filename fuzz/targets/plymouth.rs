//! Plymouth's protocol, both ways, and the `plymouth` command's arguments:
//! whatever comes, nothing panics. Each request read is sent again as it was
//! read, however the bytes were cut; each answer read is the same once
//! written again (docs/design/compatibility.md).

#![no_main]

use libfuzzer_sys::fuzz_target;
use mlem_core::plymouth::{Reader, Request, client, decode_answer};

/// Every request in `bytes`, read `cut` bytes at a time, up to a problem.
fn requests(bytes: &[u8], cut: usize) -> Vec<Request> {
    let mut reader = Reader::default();
    let mut read = Vec::new();
    for chunk in bytes.chunks(cut) {
        reader.push(chunk);
        while let Some(request) = reader.next_request() {
            match request {
                Ok(request) => read.push(request),
                Err(_) => return read,
            }
        }
    }
    read
}

fuzz_target!(|bytes: &[u8]| {
    let whole = requests(bytes, bytes.len().max(1));
    let cut = usize::from(bytes.first().copied().unwrap_or(1)).max(1);
    assert_eq!(requests(bytes, cut), whole, "cut in {cut}");
    for request in &whole {
        if let Some(encoded) = request.encode() {
            assert_eq!(requests(&encoded, encoded.len()), [request.clone()]);
        }
    }

    if let Some(Ok((answer, used))) = decode_answer(bytes) {
        assert!(used <= bytes.len());
        let encoded = answer.encode();
        assert_eq!(decode_answer(&encoded), Some(Ok((answer, encoded.len()))));
    }

    let arguments: Vec<String> =
        bytes.split(|byte| *byte == 0).map(|word| String::from_utf8_lossy(word).into_owned()).collect();
    let _ = client::parse(&arguments);
});
