//! The console's keymap beside Mlem's layout (docs/design/unlocking.md,
//! "Keyboard layout"). Mlem types with `XKBLAYOUT` of `/etc/vconsole.conf`,
//! and systemd's console agent, which asks when Mlem cannot, with the
//! kernel's keymap, `KEYMAP`. If the two put other characters on the same
//! keys, a passphrase typed at one prompt is not the one typed at the other.
//!
//! The kernel's keymaps are not XKB's, so the console's is compared as
//! systemd's own table says it is the same as an XKB layout, the table that
//! `localectl` uses; then both are compiled, and every key's characters
//! compared, without and with Shift, and with AltGr.

use xkbcommon::xkb;

use super::{Finding, Level, finding};
use crate::bundle::{Names, names_from};
use mlem_core::env_file;

/// systemd's table from console keymaps to XKB layouts.
pub const KBD_MODEL_MAP: &str = "/usr/share/systemd/kbd-model-map";

/// Examples of keys that differ, at most.
const EXAMPLES: usize = 3;

pub fn findings(vconsole: &str, kbd_model_map: &str) -> Vec<Finding> {
    let keymap = env_file::get(vconsole, "KEYMAP").filter(|keymap| !keymap.is_empty());
    // The kernel's own, when nothing sets one.
    let keymap = keymap.unwrap_or_else(|| "us".to_owned());
    let mlem = names_from(vconsole, kbd_model_map, &mut Vec::new());
    let mlem = first(&mlem);
    let Some(console) = row(kbd_model_map, &keymap) else {
        return vec![finding(
            Level::Note,
            format!(
                "the console's keymap {keymap} is not in systemd's table, so it is not compared with Mlem's layout {}",
                mlem.describe()
            ),
        )];
    };
    if console == mlem {
        return vec![finding(
            Level::Ok,
            format!("Mlem's layout {} is the console's keymap {keymap}, as systemd's table has it", mlem.describe()),
        )];
    }
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let compile = |names: &Names| {
        let flags = xkb::KEYMAP_COMPILE_NO_FLAGS;
        xkb::Keymap::new_from_names(&context, "", "pc105", &names.layout, &names.variant, None, flags)
    };
    let (Some(at_mlem), Some(at_console)) = (compile(&mlem), compile(&console)) else {
        return vec![finding(Level::Note, "xkbcommon cannot compile both layouts: they are not compared")];
    };
    let differences = compare(&at_mlem, &at_console);
    let plain: Vec<&Difference> = differences.iter().filter(|difference| difference.level < 2).collect();
    let keys = |differences: &mut dyn Iterator<Item = &Difference>| {
        let mut names: Vec<&str> = differences.map(|difference| difference.key.as_str()).collect();
        names.dedup();
        match names.len() {
            1 => "1 key".to_owned(),
            n => format!("{n} keys"),
        }
    };
    let with = format!("the console's keymap {keymap}, which is {} for systemd,", console.describe());
    if differences.is_empty() {
        vec![finding(Level::Ok, format!("{with} types as Mlem's layout {} on every key", mlem.describe()))]
    } else if plain.is_empty() {
        vec![finding(
            Level::Note,
            format!(
                "{with} differs from Mlem's layout {} on {}, all with AltGr: a passphrase typed without it is the \
                 same at either prompt",
                mlem.describe(),
                keys(&mut differences.iter())
            ),
        )]
    } else {
        let examples: Vec<String> = plain.iter().take(EXAMPLES).map(|difference| difference.describe()).collect();
        let remedy = match keymap_for(kbd_model_map, &mlem) {
            Some(keymap) => format!(
                "KEYMAP={keymap} in /etc/vconsole.conf, which systemd's table gives for {}, makes them one",
                mlem.describe()
            ),
            None => "`localectl set-keymap` and `localectl set-x11-keymap` make them one layout".to_owned(),
        };
        vec![finding(
            Level::Problem,
            format!(
                "{with} differs from Mlem's layout {} on {} without AltGr, such as {}: if Mlem fails, the \
                 console's prompt reads other characters for the same keys. {remedy}",
                mlem.describe(),
                keys(&mut plain.iter().copied()),
                examples.join("; ")
            ),
        )]
    }
}

/// The first layout of a list such as `fr,us`: the one a prompt starts with.
fn first(names: &Names) -> Names {
    let take = |list: &str| list.split(',').next().unwrap_or_default().trim().to_owned();
    Names { layout: take(&names.layout), variant: take(&names.variant), ..Names::default() }
}

/// The layout that systemd's table gives a console keymap.
fn row(kbd_model_map: &str, keymap: &str) -> Option<Names> {
    let line = kbd_model_map
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .find(|fields| fields.first() == Some(&keymap))?;
    let dash = |field: Option<&&str>| field.filter(|field| **field != "-").map_or_else(String::new, |f| f.to_string());
    Some(first(&Names { layout: dash(line.get(1)), variant: dash(line.get(3)), ..Names::default() }))
}

/// The console keymap that systemd's table gives for this layout, if one.
fn keymap_for(kbd_model_map: &str, layout: &Names) -> Option<String> {
    kbd_model_map
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .filter_map(|line| line.split_whitespace().next())
        .find(|keymap| row(kbd_model_map, keymap).as_ref() == Some(layout))
        .map(str::to_owned)
}

impl Names {
    fn describe(&self) -> String {
        if self.variant.is_empty() { self.layout.clone() } else { format!("{}({})", self.layout, self.variant) }
    }
}

/// A key that types one thing at Mlem and another at the console.
#[derive(Debug)]
struct Difference {
    key: String,
    /// 0 and 1 without and with Shift; 2 and 3 with AltGr.
    level: u32,
    mlem: u32,
    console: u32,
}

impl Difference {
    fn describe(&self) -> String {
        let shown = |code: u32| match char::from_u32(code) {
            Some(' ') => "a space".to_owned(),
            Some('\u{a0}') => "a no-break space".to_owned(),
            Some('\u{202f}') => "a narrow no-break space".to_owned(),
            Some(c) if code > 0x20 => format!("{c:?}"),
            _ => "nothing".to_owned(),
        };
        let shift = if self.level == 1 { " with Shift" } else { "" };
        format!("{}{shift}, {} at Mlem and {} at the console", self.key, shown(self.mlem), shown(self.console))
    }
}

/// What each key types at each of its first four levels, in both.
fn compare(mlem: &xkb::Keymap, console: &xkb::Keymap) -> Vec<Difference> {
    let typed = |keymap: &xkb::Keymap, key: xkb::Keycode, level: u32| {
        // A key with fewer levels ignores the modifiers it has none for:
        // Shift on the space bar of a layout whose space has one level, or
        // AltGr on a key with two, as its type says.
        let levels = keymap.num_levels_for_key(key, 0);
        if levels == 0 {
            return 0;
        }
        let level = level % levels;
        let code = keymap.key_get_syms_by_level(key, 0, level).first().map_or(0, |sym| xkb::keysym_to_utf32(*sym));
        // Control characters, such as Return's and Tab's, are not typed.
        if code < 0x20 || code == 0x7f { 0 } else { code }
    };
    let low = mlem.min_keycode().raw().max(console.min_keycode().raw());
    let high = mlem.max_keycode().raw().min(console.max_keycode().raw());
    let mut out = Vec::new();
    for raw in low..=high {
        let key = xkb::Keycode::new(raw);
        for level in 0..4 {
            let (at_mlem, at_console) = (typed(mlem, key, level), typed(console, key, level));
            if at_mlem != at_console {
                let key = mlem.key_get_name(key).unwrap_or("?").to_owned();
                out.push(Difference { key, level, mlem: at_mlem, console: at_console });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rows of systemd's table that the tests use.
    const TABLE: &str = "\
# consolelayout\t\txlayout\txmodel\t\txvariant\txoptions\t\tbcp47
us\t\t\tus\tpc105\t\t-\t\tterminate:ctrl_alt_bksp\t\ten-US,en
fr\t\t\tfr\tpc105\t\t-\t\tterminate:ctrl_alt_bksp\t\tfr-FR,fr
fr-latin9\t\tfr\tpc105\t\tlatin9\t\tterminate:ctrl_alt_bksp\t\t-
de\t\t\tde\tpc105\t\t-\t\tterminate:ctrl_alt_bksp\t\tde-DE
";

    fn level(vconsole: &str) -> (Level, String) {
        let found = findings(vconsole, TABLE);
        assert_eq!(found.len(), 1, "{found:?}");
        (found[0].level, found[0].text.clone())
    }

    #[test]
    fn the_same_layout() {
        assert_eq!(level("KEYMAP=fr-latin9\nXKBLAYOUT=fr\nXKBVARIANT=latin9\n").0, Level::Ok);
        // No XKBLAYOUT: Mlem takes the console's, from the table.
        assert_eq!(level("KEYMAP=de\n").0, Level::Ok);
        // Nothing at all: us for both.
        assert_eq!(level("").0, Level::Ok);
    }

    #[test]
    fn another_layout() {
        let (found, text) = level("KEYMAP=us\nXKBLAYOUT=fr\n");
        assert_eq!(found, Level::Problem, "{text}");
        assert!(text.contains("AE01, '&' at Mlem and '1' at the console"), "{text}");
        let (found, text) = level("XKBLAYOUT=de\n");
        assert_eq!(found, Level::Problem, "{text}");
        assert!(text.contains("us, which is us for systemd"), "{text}");
    }

    #[test]
    fn a_variant() {
        // The laptop's: `fr` at the console, `fr(latin9)` at Mlem. The key
        // left of 1 types `²` at the one and `œ` at the other.
        let (found, text) = level("KEYMAP=fr\nXKBLAYOUT=fr\nXKBVARIANT=latin9\n");
        assert_eq!(found, Level::Problem, "{text}");
        assert!(text.contains("TLDE, 'œ' at Mlem and '²' at the console"), "{text}");
        assert!(text.contains("KEYMAP=fr-latin9 in /etc/vconsole.conf"), "{text}");
    }

    #[test]
    fn a_keymap_systemd_does_not_know() {
        let (found, text) = level("KEYMAP=dvorak-programmer\nXKBLAYOUT=us\n");
        assert_eq!(found, Level::Note, "{text}");
        assert!(text.contains("is not in systemd's table"), "{text}");
    }

    #[test]
    fn the_first_of_several() {
        assert_eq!(level("KEYMAP=fr\nXKBLAYOUT=fr,us\nXKBVARIANT=,\n").0, Level::Ok);
    }
}
