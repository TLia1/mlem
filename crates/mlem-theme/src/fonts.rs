//! The fonts that a theme can use: those it names in `theme.toml`, and one of
//! Mlem's own (docs/design/rendering.md, "Images and fonts"). There is no
//! fontconfig in the initramfs, and Slint is never asked for the system's.

use std::fmt;
use std::sync::Arc;

use slint::PlatformError;
use slint::fontique_012::fontique::{
    Blob, Collection, CollectionOptions, FallbackKey, GenericFamily, Script, ScriptExt,
};
use slint::fontique_012::set_shared_collection;

/// The plain look's font: Inter, cut down to Latin. Without any font Slint
/// panics at the first text (docs/development/milestones.md, M4).
const BUILT_IN: &[u8] = include_bytes!("../../mlemd/fonts/Inter-Regular.subset.ttf");

/// Every font a theme has.
pub struct Fonts(Collection);

impl Fonts {
    /// The built-in one, and then `files`, the contents of the theme's. The
    /// theme's come first wherever a family is asked for.
    pub fn new(files: Vec<Vec<u8>>) -> Self {
        let mut fonts = Collection::new(CollectionOptions { shared: true, system_fonts: false });
        let mut families = Vec::new();
        for data in files.into_iter().map(|data| data.into_boxed_slice()) {
            let blob: Blob<u8> = Blob::new(Arc::new(data));
            families.extend(fonts.register_fonts(blob, None).iter().map(|(family, _)| *family));
        }
        let own = fonts.register_fonts(Blob::new(Arc::new(BUILT_IN)), None);
        families.extend(own.iter().map(|(family, _)| *family));
        families.dedup();
        for family in [GenericFamily::SansSerif, GenericFamily::SystemUi, GenericFamily::UiSansSerif] {
            fonts.append_generic_families(family, families.iter().copied());
        }
        for (script, _) in Script::all_samples() {
            fonts.append_fallbacks(FallbackKey::new(*script, None), families.iter().copied());
        }
        Self(fonts)
    }

    /// Only the built-in one: with that, a theme looks the same everywhere.
    pub fn built_in() -> Self {
        Self::new(Vec::new())
    }

    /// Gives them to Slint. To be called once, before a platform is set.
    pub fn install(self) -> Result<(), PlatformError> {
        set_shared_collection(self.0)
    }
}

impl fmt::Debug for Fonts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Fonts")
    }
}
