//! `mlem bundle`: the one file in the initramfs with what `mlemd` needs
//! from the system (docs/design/configuration.md, "The bundle"). M1 puts
//! in the keymap and the Compose table (docs/design/input.md, "Keymap"),
//! M2 the settings, M3 the bridge frame's pictures ([`crate::handoff`]),
//! M4 the theme's files (docs/design/themes.md, "Theme folder").
//!
//! It never fails: an initramfs hook that stops would leave a machine
//! without an initramfs. Whatever cannot be had is left out, and `mlemd`
//! uses its own: a US keyboard, and no dead keys. A setting that is wrong
//! has its default, and the rest of its file still counts.

use std::fs;
use std::path::{Path, PathBuf};

use mlem_core::bundle::{self, names};
use std::collections::BTreeMap;

use mlem_core::config::theme;
use mlem_core::config::{Loose, Problem, Severity};
use mlem_core::env_file;
use mlem_core::locale::Locale;
use mlem_core::renderer::OsRelease;
use mlem_theme::{Source, Theme};
use xkbcommon::xkb::{self, compose};

/// Where X11's Compose tables are, on every distribution.
const X11_LOCALE: &str = "/usr/share/X11/locale";
/// systemd's table from console keymaps to XKB layouts, as `localectl` uses it.
const KBD_MODEL_MAP: &str = "/usr/share/systemd/kbd-model-map";
/// The locale whose Compose table every UTF-8 locale of X11 uses.
const COMMON_LOCALE: &str = "en_US.UTF-8";
/// Includes inside includes, at most.
const DEPTH: usize = 8;

/// The layout, as `/etc/vconsole.conf` names it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Names {
    pub layout: String,
    pub variant: String,
    pub model: String,
    pub options: String,
}

/// What was put in, for the summary.
#[derive(Debug, Default)]
pub struct Made {
    pub bytes: Vec<u8>,
    pub notes: Vec<String>,
}

/// Where Catnip's handoff pictures come from.
#[derive(Debug, Clone, Default)]
pub struct Catnip {
    /// The `catnipctl` to ask.
    pub catnipctl: String,
    /// The ESP to ask about, if not the one `catnipctl` finds.
    pub esp: Option<PathBuf>,
}

/// Makes the bundle from the settings in `root`/etc, with the keymaps and
/// Compose tables of this system, and Catnip's handoff pictures.
pub fn make(root: &Path, catnip: &Catnip) -> Made {
    make_with(root, catnip, None)
}

/// A theme that takes the place of `splash.theme`, for `mlem try`: its
/// name, and its folder if it is not where themes are installed.
#[derive(Debug, Clone)]
pub struct Instead {
    pub name: String,
    pub folder: Option<PathBuf>,
}

/// The same, with `instead` as the theme.
pub fn make_with(root: &Path, catnip: &Catnip, instead: Option<&Instead>) -> Made {
    let mut notes = Vec::new();
    let (mut config, problems) = crate::settings::load(root);
    if let Some(instead) = instead {
        config.splash.theme.clone_from(&instead.name);
    }
    for problem in &problems {
        notes.push(problem.in_full());
    }
    if problems.iter().any(|problem| problem.severity == Severity::Error) {
        notes.push("the settings above that are wrong have their defaults in this bundle: see `mlem check`".to_owned());
    }
    let settings = config.to_toml();
    let vconsole = fs::read_to_string(root.join("etc/vconsole.conf")).unwrap_or_default();
    let names = names_from(&vconsole, &fs::read_to_string(KBD_MODEL_MAP).unwrap_or_default(), &mut notes);
    let context = xkb::Context::new(xkb::CONTEXT_NO_ENVIRONMENT_NAMES);
    let (keymap, names) = match compile(&context, &names) {
        Some(keymap) => (Some(keymap), names),
        None => {
            notes.push(format!(
                "there is no keyboard layout {:?} with the variant {:?}: using us",
                names.layout, names.variant
            ));
            let us = Names { layout: "us".to_owned(), ..Names::default() };
            (compile(&context, &us), us)
        }
    };
    let keymap = keymap.or_else(|| {
        notes.push("xkbcommon has no keymaps on this system: mlemd uses its own US one".to_owned());
        None
    });

    let locale_conf = fs::read_to_string(root.join("etc/locale.conf")).unwrap_or_default();
    let locale = locale(&locale_conf);
    let with_multi_key = keymap.as_ref().is_some_and(|text| text.contains("Multi_key"));
    let compose = compose_table(Path::new(X11_LOCALE), &locale, with_multi_key, &mut notes);
    let compose = compose.filter(|(table, locale)| {
        let parses = compose::Table::new_from_buffer(
            &context,
            table,
            locale,
            compose::FORMAT_TEXT_V1,
            compose::COMPILE_NO_FLAGS,
        )
        .is_ok();
        if !parses {
            notes.push(format!("xkbcommon cannot read the Compose table of {locale}: dead keys type nothing"));
        }
        parses
    });

    let pictures = if config.handoff.catnip {
        crate::handoff::pictures(&catnip.catnipctl, catnip.esp.as_deref(), &mut notes)
    } else {
        Vec::new()
    };

    // The theme's texts: as for messages, whatever the Compose table's is.
    let language = Locale::name_in(&locale_conf).filter(|name| !Locale::from_name(name).tags().is_empty());
    let speaking = language.as_deref().map(Locale::from_name).unwrap_or_default();
    let folder = instead.and_then(|instead| instead.folder.as_deref());
    let theme_files = theme_files(root, &config.splash.theme, folder, &config.theme_options, &speaking, &mut notes);
    let state = state(root, &config.splash.theme, &mut notes);

    let mut entries: Vec<(&str, &[u8])> = vec![(names::SETTINGS, settings.as_bytes())];
    for (name, picture) in &pictures {
        entries.push((name, picture));
    }
    for (name, bytes) in &theme_files {
        entries.push((name, bytes));
    }
    if let Some(keymap) = &keymap {
        entries.push((names::KEYMAP, keymap.as_bytes()));
        entries.push((names::LAYOUTS, names.layout.as_bytes()));
        notes.push(format!(
            "keymap: {}{}{}",
            names.layout,
            if names.variant.is_empty() { String::new() } else { format!(" ({})", names.variant) },
            if names.options.is_empty() { String::new() } else { format!(", {}", names.options) },
        ));
    }
    if let Some(state) = &state {
        entries.push((names::STATE, state.as_bytes()));
    }
    if let Some((table, locale)) = &compose {
        entries.push((names::COMPOSE, table));
        entries.push((names::COMPOSE_LOCALE, locale.as_bytes()));
        notes.push(format!("Compose: {locale}, {} KiB", table.len() / 1024));
    }
    if let Some(language) = &language {
        entries.push((names::LANGUAGE, language.as_bytes()));
        notes.push(format!("language: {language}"));
    }
    Made { bytes: bundle::write(&entries), notes }
}

/// `/var/lib/mlem/state.toml`, as `mlem save` wrote it, if it can be read:
/// what progress is measured against (docs/design/configuration.md, "State").
fn state(root: &Path, theme: &str, notes: &mut Vec<String>) -> Option<String> {
    let path = root.join(crate::save::STATE.trim_start_matches('/'));
    let text = fs::read_to_string(&path).ok()?;
    match mlem_core::state::State::read(&text) {
        Ok(state) => {
            let same = state.boots.iter().filter(|boot| boot.theme == theme).count();
            notes.push(format!("state: {} earlier boots, {same} of them with {theme}", state.boots.len()));
            Some(text)
        }
        Err(e) => {
            notes.push(format!("{} is not used: {e}; progress is not known at the next boot", path.display()));
            None
        }
    }
}

/// The files of the theme the settings name, and of those it extends, each
/// as `themes/NAME/PATH` (docs/design/themes.md, "A theme on top of
/// another"). None for the default theme, which is part of the renderer,
/// nor for the plain look. A theme that cannot be found, or is too large,
/// is left out, and `mlemd` shows the default one.
fn theme_files(
    root: &Path,
    name: &str,
    folder: Option<&Path>,
    options: &BTreeMap<String, Loose>,
    language: &Locale,
    notes: &mut Vec<String>,
) -> Vec<(String, Vec<u8>)> {
    if name == theme::DEFAULT || name == theme::PLAIN {
        notes.push(format!("theme: {name}"));
        return Vec::new();
    }
    let places: Vec<PathBuf> = theme::THEMES.iter().map(|folder| root.join(folder.trim_start_matches('/'))).collect();
    let found = || places.iter().map(|place| place.join(name)).find(|folder| folder.is_dir());
    let Some(folder) = folder.map(Path::to_owned).or_else(found) else {
        notes.push(format!("there is no theme {name:?} in {}: the default theme is shown", theme::THEMES.join(" or ")));
        return Vec::new();
    };
    let source = Source::at_among(&folder, &places).named(name).speaking(language);
    if !source.entry().is_file() && source.unusable().is_none() {
        notes.push(format!("theme {name}: there is no {}: the default theme is shown", source.file().entry));
        return Vec::new();
    }
    let layers = source.layers().to_vec();
    // Compiled as the renderer will: one that does not compile stays out.
    // Which options fit is only known when it is shown, by the renderer.
    match Theme::load(source, options, OsRelease::default()) {
        Ok(theme) => notes.extend(theme.problems().iter().map(Problem::in_full)),
        Err(problems) => {
            notes.extend(problems.iter().map(Problem::in_full));
            notes.push(format!("theme {name} does not compile: the default theme is shown"));
            return Vec::new();
        }
    }
    let mut files = Vec::new();
    let mut total = 0;
    for layer in layers.iter().filter(|layer| !layer.is_built_in()) {
        let mut own = Vec::new();
        if let Err(e) = gather(&layer.folder, Path::new(""), &mut own, &mut total) {
            notes.push(format!("theme {}: {e}: the default theme is shown", layer.name));
            return Vec::new();
        }
        files.extend(own.into_iter().map(|(path, bytes)| (format!("{}{}/{path}", names::THEMES, layer.name), bytes)));
    }
    if total > theme::MOST_BYTES {
        notes.push(format!(
            "theme {name} has {} MB of files, more than {} MB: the default theme is shown",
            total >> 20,
            theme::MOST_BYTES >> 20
        ));
        return Vec::new();
    }
    let extends: Vec<&str> = layers[1..].iter().map(|layer| layer.name.as_str()).collect();
    let extends = if extends.is_empty() { String::new() } else { format!(", extending {}", extends.join(", ")) };
    notes.push(format!("theme: {name}{extends}, {} files, {} KiB", files.len(), total / 1024));
    files
}

/// Every file under `folder`/`path`, but hidden ones and the gallery's
/// `preview.png`, which Mlem does not read. Links are not followed.
fn gather(folder: &Path, path: &Path, files: &mut Vec<(String, Vec<u8>)>, total: &mut u64) -> std::io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(folder.join(path))?.collect::<Result<_, _>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.starts_with('.') || (path.as_os_str().is_empty() && name == "preview.png") {
            continue;
        }
        let inner = path.join(name);
        let kind = entry.file_type()?;
        if kind.is_dir() {
            gather(folder, &inner, files, total)?;
        } else if kind.is_file() {
            *total += entry.metadata()?.len();
            if *total > theme::MOST_BYTES {
                // Said by the caller: nothing more needs reading.
                return Ok(());
            }
            let Some(text) = inner.to_str() else { continue };
            files.push((text.to_owned(), fs::read(folder.join(&inner))?));
        }
    }
    Ok(())
}

/// `XKBLAYOUT` and the others; without them, what systemd's table makes of
/// `KEYMAP`, as `localectl` would; without that, `us`.
pub fn names_from(vconsole: &str, kbd_model_map: &str, notes: &mut Vec<String>) -> Names {
    let get = |key| env_file::get(vconsole, key).unwrap_or_default();
    let names = Names {
        layout: get("XKBLAYOUT"),
        variant: get("XKBVARIANT"),
        model: get("XKBMODEL"),
        options: get("XKBOPTIONS"),
    };
    if !names.layout.is_empty() {
        return names;
    }
    let keymap = get("KEYMAP");
    if !keymap.is_empty() {
        for line in kbd_model_map.lines().filter(|line| !line.trim_start().starts_with('#')) {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if let [console, layout, model, variant, options, ..] = fields[..]
                && console == keymap
            {
                let dash = |field: &str| if field == "-" { String::new() } else { field.to_owned() };
                notes.push(format!("no XKBLAYOUT: the console's keymap {keymap} is the layout {layout}"));
                return Names {
                    layout: dash(layout),
                    variant: dash(variant),
                    model: dash(model),
                    options: dash(options),
                };
            }
        }
        notes.push(format!("no XKBLAYOUT, and no layout for the console's keymap {keymap}: using us"));
    }
    Names { layout: "us".to_owned(), ..Names::default() }
}

fn compile(context: &xkb::Context, names: &Names) -> Option<String> {
    let options = (!names.options.is_empty()).then(|| names.options.clone());
    let flags = xkb::KEYMAP_COMPILE_NO_FLAGS;
    let keymap = xkb::Keymap::new_from_names(context, "", &names.model, &names.layout, &names.variant, options, flags)?;
    Some(keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1))
}

/// The locale that decides about Compose: `LC_ALL`, `LC_CTYPE` or `LANG`.
/// Mlem only types UTF-8, and `C` has no sequences at all.
fn locale(locale_conf: &str) -> String {
    let set =
        ["LC_ALL", "LC_CTYPE", "LANG"].iter().find_map(|key| env_file::get(locale_conf, key).filter(|v| !v.is_empty()));
    match set {
        Some(locale) if utf8(&locale) => normalised(&locale),
        _ => COMMON_LOCALE.to_owned(),
    }
}

fn utf8(locale: &str) -> bool {
    locale.split_once('.').is_some_and(|(_, codeset)| {
        let codeset = codeset.split('@').next().unwrap_or_default().to_ascii_lowercase().replace('-', "");
        codeset == "utf8"
    })
}

/// `fr_FR.utf8` as X11 names it: `fr_FR.UTF-8`.
fn normalised(locale: &str) -> String {
    match locale.split_once('.') {
        Some((language, rest)) => {
            let modifier = rest.split_once('@').map(|(_, modifier)| format!("@{modifier}")).unwrap_or_default();
            format!("{language}.UTF-8{modifier}")
        }
        None => locale.to_owned(),
    }
}

/// The Compose table of `locale` from X11's folder, as one text without
/// includes or comments, and the locale it is for. Sequences with the
/// Compose key in them are left out when the keymap has none.
fn compose_table(x11: &Path, locale: &str, with_multi_key: bool, notes: &mut Vec<String>) -> Option<(Vec<u8>, String)> {
    let dir = fs::read_to_string(x11.join("compose.dir")).ok();
    let path =
        dir.as_deref().and_then(|dir| table_for(dir, locale)).map(|path| (path, locale.to_owned())).or_else(|| {
            notes.push(format!("X11 has no Compose table for {locale}: using that of {COMMON_LOCALE}"));
            dir.as_deref().and_then(|dir| table_for(dir, COMMON_LOCALE)).map(|path| (path, COMMON_LOCALE.to_owned()))
        });
    let Some((path, locale)) = path else {
        notes.push(format!("there are no Compose tables in {}: dead keys type nothing", x11.display()));
        return None;
    };
    let path = x11.join(path);
    let mut out = Vec::new();
    match flatten(&path, &path, x11, with_multi_key, DEPTH, &mut out) {
        Ok(()) => Some((out, locale)),
        Err(e) => {
            notes.push(format!("cannot read {}: {e}: dead keys type nothing", path.display()));
            None
        }
    }
}

/// `en_US.UTF-8/Compose` for `fr_FR.UTF-8`, from `compose.dir`.
fn table_for<'a>(compose_dir: &'a str, locale: &str) -> Option<&'a str> {
    compose_dir.lines().filter(|line| !line.starts_with('#')).find_map(|line| {
        let mut words = line.split_whitespace();
        let path = words.next()?.trim_end_matches(':');
        (words.next()? == locale).then_some(path)
    })
}

/// Appends `path` to `out`, with its includes in their place.
fn flatten(
    path: &Path,
    own: &Path,
    x11: &Path,
    with_multi_key: bool,
    depth: usize,
    out: &mut Vec<u8>,
) -> std::io::Result<()> {
    let text = fs::read_to_string(path)?;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("include") {
            let Some(included) =
                rest.trim().strip_prefix('"').and_then(|rest| rest.split_once('"')).map(|(name, _)| name)
            else {
                continue;
            };
            // %L is the locale's own table, %S X11's folder; %H, a home, has no place at boot.
            if included.contains("%H") || depth == 0 {
                continue;
            }
            let included =
                PathBuf::from(included.replace("%L", &own.to_string_lossy()).replace("%S", &x11.to_string_lossy()));
            if included == path {
                continue;
            }
            flatten(&included, own, x11, with_multi_key, depth - 1, out)?;
            continue;
        }
        if !with_multi_key && trimmed.contains("<Multi_key>") {
            continue;
        }
        out.extend_from_slice(line.as_bytes());
        out.push(b'\n');
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAP: &str = "# consolelayout xlayout xmodel xvariant xoptions\n\
        fr\t\t\tfr\tpc105\t\t-\t\tterminate:ctrl_alt_bksp\n\
        fr-latin9\t\tfr\tpc105\t\tlatin9\t\tterminate:ctrl_alt_bksp\t-\n";

    #[test]
    fn the_layout_from_vconsole_conf() {
        let mut notes = Vec::new();
        let names = names_from("KEYMAP=fr\nXKBLAYOUT=\"fr,us\"\nXKBVARIANT=latin9,\n", MAP, &mut notes);
        assert_eq!((names.layout.as_str(), names.variant.as_str()), ("fr,us", "latin9,"));
        let names = names_from("KEYMAP=fr-latin9\n", MAP, &mut notes);
        assert_eq!((names.layout.as_str(), names.variant.as_str(), names.model.as_str()), ("fr", "latin9", "pc105"));
        assert_eq!(names_from("KEYMAP=dvorak-xx\n", MAP, &mut notes).layout, "us");
        assert_eq!(names_from("", MAP, &mut notes).layout, "us");
    }

    #[test]
    fn a_theme_goes_in_with_its_files() {
        let root = std::env::temp_dir().join(format!("mlem-theme-{}", std::process::id()));
        let folder = root.join("usr/share/mlem/themes/rise");
        fs::create_dir_all(folder.join("pulse")).unwrap();
        fs::write(folder.join("theme.toml"), "[theme]\nentry = \"rise.slint\"\n").unwrap();
        fs::write(folder.join("pulse/00.png"), [1, 2, 3]).unwrap();
        fs::write(folder.join("preview.png"), [0]).unwrap();
        fs::write(folder.join(".hidden"), [0]).unwrap();
        let mut notes = Vec::new();
        fs::write(folder.join("rise.slint"), "export component Splash inherits Window {}").unwrap();
        let options = BTreeMap::new();
        let files = theme_files(&root, "rise", None, &options, &Locale::default(), &mut notes);
        let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["themes/rise/pulse/00.png", "themes/rise/rise.slint", "themes/rise/theme.toml"]);
        assert!(
            theme_files(&root, "default", None, &options, &Locale::default(), &mut notes).is_empty(),
            "the default theme is in the renderer"
        );
        assert!(theme_files(&root, "gone", None, &options, &Locale::default(), &mut notes).is_empty());
        assert!(notes.iter().any(|note| note.contains("there is no theme \"gone\"")), "{notes:?}");
        fs::write(folder.join("rise.slint"), "export component Splash inherits Window { x }").unwrap();
        assert!(
            theme_files(&root, "rise", None, &options, &Locale::default(), &mut notes).is_empty(),
            "it does not compile"
        );
        assert!(notes.iter().any(|note| note.contains("rise.slint:1:")), "{notes:?}");
        fs::write(folder.join("rise.slint"), "export component Splash inherits Window {}").unwrap();
        // A theme on top of it, in the administrator's folder, takes it along.
        let mine = root.join("etc/mlem/themes/mine");
        fs::create_dir_all(&mine).unwrap();
        fs::write(mine.join("theme.toml"), "[theme]\nextends = \"rise\"\n").unwrap();
        fs::write(mine.join("logo.png"), [4]).unwrap();
        let files = theme_files(&root, "mine", None, &options, &Locale::default(), &mut notes);
        let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            [
                "themes/mine/logo.png",
                "themes/mine/theme.toml",
                "themes/rise/pulse/00.png",
                "themes/rise/rise.slint",
                "themes/rise/theme.toml",
            ]
        );
        assert!(notes.iter().any(|note| note.starts_with("theme: mine, extending rise, 5 files")), "{notes:?}");
        fs::write(mine.join("theme.toml"), "[theme]\nextends = \"gone\"\n").unwrap();
        assert!(
            theme_files(&root, "mine", None, &options, &Locale::default(), &mut notes).is_empty(),
            "what it extends is missing"
        );
        assert!(notes.iter().any(|note| note.contains("there is no theme \"gone\"")), "{notes:?}");
        fs::remove_file(folder.join("rise.slint")).unwrap();
        assert!(
            theme_files(&root, "rise", None, &options, &Locale::default(), &mut notes).is_empty(),
            "no entry, no theme"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_locale_for_compose() {
        assert_eq!(locale("LANG=fr_FR.UTF-8\n"), "fr_FR.UTF-8");
        assert_eq!(locale("LANG=fr_FR.utf8\nLC_CTYPE=de_DE.UTF-8\n"), "de_DE.UTF-8");
        assert_eq!(locale("LANG=C\n"), COMMON_LOCALE);
        assert_eq!(locale("LANG=fr_FR.ISO-8859-1\n"), COMMON_LOCALE);
        assert_eq!(locale(""), COMMON_LOCALE);
        assert_eq!(normalised("sr_RS.utf8@latin"), "sr_RS.UTF-8@latin");
    }

    #[test]
    fn includes_are_put_in() {
        let x11 = std::env::temp_dir().join(format!("mlem-bundle-{}", std::process::id()));
        fs::create_dir_all(x11.join("en_US.UTF-8")).unwrap();
        fs::create_dir_all(x11.join("fi_FI.UTF-8")).unwrap();
        fs::write(
            x11.join("compose.dir"),
            "# names\nen_US.UTF-8/Compose:\t\ten_US.UTF-8\nfi_FI.UTF-8/Compose\t\tfi_FI.UTF-8\n",
        )
        .unwrap();
        fs::write(
            x11.join("en_US.UTF-8/Compose"),
            "# comment\n<dead_circumflex> <e> : \"ê\" ecircumflex # with a comment\n<Multi_key> <e> <e> : \"ə\"\n",
        )
        .unwrap();
        fs::write(
            x11.join("fi_FI.UTF-8/Compose"),
            "include \"%S/en_US.UTF-8/Compose\"\ninclude \"%H/.XCompose\"\n<dead_tilde> <n> : \"ñ\"\n",
        )
        .unwrap();
        let mut notes = Vec::new();
        let (table, locale) = compose_table(&x11, "fi_FI.UTF-8", false, &mut notes).unwrap();
        assert_eq!(locale, "fi_FI.UTF-8");
        assert_eq!(
            String::from_utf8(table).unwrap(),
            "<dead_circumflex> <e> : \"ê\" ecircumflex # with a comment\n<dead_tilde> <n> : \"ñ\"\n"
        );
        let (table, locale) = compose_table(&x11, "xx_XX.UTF-8", true, &mut notes).unwrap();
        assert_eq!(locale, COMMON_LOCALE);
        assert!(String::from_utf8(table).unwrap().contains("<Multi_key>"));
        fs::remove_dir_all(&x11).unwrap();
    }

    #[test]
    fn a_bundle_from_this_system() {
        let root = std::env::temp_dir().join(format!("mlem-bundle-root-{}", std::process::id()));
        fs::create_dir_all(root.join("etc")).unwrap();
        fs::write(
            root.join("etc/vconsole.conf"),
            "XKBLAYOUT=fr,us\nXKBVARIANT=latin9,\nXKBOPTIONS=grp:alt_shift_toggle\n",
        )
        .unwrap();
        fs::write(root.join("etc/locale.conf"), "LANG=fr_FR.UTF-8\n").unwrap();
        let made = make(&root, &Catnip { catnipctl: "/nonexistent/catnipctl".into(), esp: None });
        let index = bundle::Index::parse(&made.bytes, made.bytes.len() as u64).unwrap();
        let entry = |name| {
            let entry = index.get(name)?;
            Some(String::from_utf8_lossy(&made.bytes[entry.offset as usize..][..entry.length as usize]).into_owned())
        };
        assert_eq!(entry(names::LAYOUTS).as_deref(), Some("fr,us"), "{:?}", made.notes);
        assert_eq!(entry(names::SETTINGS), Some(mlem_core::config::Config::default().to_toml()));
        assert!(entry(names::KEYMAP).is_some_and(|keymap| keymap.contains("xkb_keymap")));
        assert_eq!(entry(names::LANGUAGE).as_deref(), Some("fr_FR.UTF-8"));
        if Path::new(X11_LOCALE).join("compose.dir").exists() {
            assert_eq!(entry(names::COMPOSE_LOCALE).as_deref(), Some("fr_FR.UTF-8"));
            let compose = entry(names::COMPOSE).unwrap();
            assert!(compose.contains("<dead_circumflex> <e>") && !compose.contains("<Multi_key>"));
        }
        // In English, the theme's texts stay as they are.
        fs::write(root.join("etc/locale.conf"), "LANG=C.UTF-8\nLC_MESSAGES=C\n").unwrap();
        let made = make(&root, &Catnip { catnipctl: "/nonexistent/catnipctl".into(), esp: None });
        let index = bundle::Index::parse(&made.bytes, made.bytes.len() as u64).unwrap();
        assert!(index.get(names::LANGUAGE).is_none());
        fs::remove_dir_all(&root).unwrap();
    }
}
