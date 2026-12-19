//! Catnip's `CatnipHandoff` variable, as `mlemd` reads it from `efivarfs`:
//! four bytes of attributes, then the variable. Whatever is in it, nothing
//! panics; a variable Mlem believes has a mode, a picture inside it, and
//! reads back the same; and the bridge frame placed from it lies inside
//! any screen it is placed on.

#![no_main]

use libfuzzer_sys::fuzz_target;
use mlem_core::handoff::{self, Facts, Variable};
use mlem_core::plain::Rgb;

fuzz_target!(|file: &[u8]| {
    let Some((attributes, data)) = file.split_first_chunk::<4>() else { return };
    let parsed = Variable::parse(u32::from_le_bytes(*attributes), data);
    if let Ok(variable) = &parsed {
        assert!(variable.mode.0 > 0 && variable.mode.1 > 0);
        if let Some(placed) = &variable.picture {
            assert!(placed.rect.inside(variable.mode), "{:?} outside {:?}", placed.rect, variable.mode);
        }
        assert_eq!(Variable::parse(0, &variable.to_bytes()).as_ref(), Ok(variable));
    }
    let bundled = parsed
        .as_ref()
        .ok()
        .and_then(|variable| variable.picture.as_ref())
        .map(|placed| (placed.sha256, placed.rect.size()))
        .into_iter()
        .collect::<Vec<_>>();
    let lit = parsed.as_ref().ok().map(|variable| variable.mode);
    let facts = Facts {
        variable: Some(parsed),
        bgrt: None,
        bgrt_image: None,
        bundled: &bundled,
        lit,
        believe_catnip: true,
        firmware_logo: true,
        colour: Rgb(0, 0, 0),
    };
    let (bridge, _) = handoff::decide(&facts);
    for size in [(1, 1), (640, 480), (1280, 800), (1920, 1080), (3840, 2160)].into_iter().chain(lit) {
        if let Some((_, rect)) = bridge.place(size) {
            assert!(rect.inside(size), "{rect:?} outside {size:?}");
        }
    }
});
