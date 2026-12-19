//! The firmware's logo, as the BGRT points at it and `mlemd` reads it from
//! `/sys/firmware/acpi/bgrt`: whatever the BMP holds, nothing panics, and
//! a picture read from it has every pixel of its size, opaque; the size
//! read alone is the same.

#![no_main]

use libfuzzer_sys::fuzz_target;
use mlem_core::handoff::Bgrt;
use mlem_core::picture::Picture;

fuzz_target!(|file: &[u8]| {
    if let Ok(picture) = Picture::from_bmp(file) {
        assert_eq!(picture.rgba.len(), picture.width as usize * picture.height as usize * 4);
        assert!(picture.rgba.chunks_exact(4).all(|pixel| pixel[3] == 255), "a firmware's logo is opaque");
        assert_eq!(Picture::bmp_size(file), Some((picture.width, picture.height)));
    }
    // The table's three files, from the first bytes as text.
    let text = String::from_utf8_lossy(&file[..file.len().min(24)]);
    let mut fields = text.splitn(3, ',');
    if let (Some(status), Some(x), Some(y)) = (fields.next(), fields.next(), fields.next())
        && let Some(table) = Bgrt::parse(status, x, y)
    {
        let _ = table.doubt();
    }
});
