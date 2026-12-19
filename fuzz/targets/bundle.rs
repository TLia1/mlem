//! The bundle, as `mlemd` reads it from the initramfs: whatever is in the
//! file, nothing panics, every entry lies inside it, and the settings in it
//! are read as `mlemd` reads them.

#![no_main]

use std::path::Path;

use libfuzzer_sys::fuzz_target;
use mlem_core::bundle::names::SETTINGS;
use mlem_core::bundle::{INDEX_LIMIT, Index};
use mlem_core::config::Config;

fuzz_target!(|file: &[u8]| {
    let head = &file[..file.len().min(INDEX_LIMIT)];
    let Ok(index) = Index::parse(head, file.len() as u64) else { return };
    for entry in &index.entries {
        let end = entry.offset.checked_add(entry.length).expect("an entry that ends");
        assert!(end <= file.len() as u64, "{entry:?} lies outside the file");
    }
    if let Some(entry) = index.get(SETTINGS) {
        let bytes = &file[entry.offset as usize..(entry.offset + entry.length) as usize];
        let _ = Config::default().apply(Path::new(SETTINGS), &String::from_utf8_lossy(bytes));
    }
});
