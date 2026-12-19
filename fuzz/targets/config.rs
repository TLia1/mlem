//! `mlem.toml` and its fragments: whatever is in them, nothing panics, every
//! problem is at a place in the file, and what is kept for the bundle reads
//! back the same, with no problem (docs/design/configuration.md).

#![no_main]

use std::path::Path;

use libfuzzer_sys::fuzz_target;
use mlem_core::bundle::names::SETTINGS;
use mlem_core::config::Config;

fuzz_target!(|text: &str| {
    let mut config = Config::default();
    let problems = config.apply(Path::new("mlem.toml"), text);
    let lines: Vec<&str> = text.split('\n').collect();
    for problem in problems {
        if let Some(place) = problem.place {
            let line = lines.get(place.line.checked_sub(1).expect("lines begin at 1")).expect("a line of the file");
            assert!(place.column >= 1 && place.column <= line.chars().count() + 1, "{problem}");
        }
    }
    let kept = config.to_toml();
    let mut again = Config::default();
    let problems = again.apply(Path::new(SETTINGS), &kept);
    assert!(problems.is_empty(), "{kept}\n{problems:?}");
    assert_eq!(again.to_toml(), kept);
});
