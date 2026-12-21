//! From keys to edits: the layout, dead keys and Compose, held keys, the
//! locks and their lights (docs/design/input.md, "Keymap" and "Keys").
//!
//! All keyboards count as one, as in Mrrp's greeter. The keymap comes from
//! the bundle as text, compiled by `mlem bundle` when the initramfs was
//! built: there is no `/usr/share/X11/xkb` at boot.

use std::time::Duration;

use mlem_core::Edit;
use mlem_sys::input::{Leds, Repeat};
use xkbcommon::xkb::{self, KeyDirection, Keycode, Keysym, compose};

use crate::log::{info, warning};

/// XKB counts keys as X11 does, which starts 8 later than the kernel.
const OFFSET: u32 = 8;

/// The kernel's numbers for the keys that make SysRq: `KEY_LEFTALT`,
/// `KEY_RIGHTALT` and `KEY_SYSRQ`.
const LEFT_ALT: u16 = 56;
const RIGHT_ALT: u16 = 100;
const SYSRQ: u16 = 99;

/// What the kernel uses when a keyboard does not say: 250 ms, then every 33 ms.
pub const KERNEL_REPEAT: Repeat = Repeat { delay: 250, period: 33 };

/// A keymap for when the bundle has none, or one that xkbcommon refuses:
/// `xkbcli compile-keymap --layout us`, from xkeyboard-config 2.49.
const US: &str = include_str!("../keymaps/us.xkb");

/// What a key does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Press {
    Nothing,
    /// Characters to add to what is typed: one, or a few from Compose.
    Text(String),
    Edit(Edit),
    /// Ctrl+Alt and a function key.
    SwitchVt(u32),
    CtrlAltDelete,
    /// Alt+SysRq and a key: the kernel's function for it, such as `b`.
    SysRq(char),
    /// Ctrl+Alt+Backspace, which ends `mlem try`.
    End,
}

/// What the bundle gives for the keyboard.
#[derive(Debug, Default)]
pub struct Keymap {
    pub keymap: Option<String>,
    /// `XKBLAYOUT`'s short names, such as `fr,us`.
    pub layouts: Option<String>,
    pub compose: Option<Vec<u8>>,
    pub compose_locale: Option<String>,
}

/// All keyboards together, as if they were one.
pub struct Keys {
    keymap: xkb::Keymap,
    state: xkb::State,
    compose: Option<compose::State>,
    layouts: Vec<String>,
    repeat: Repeat,
    repeating: Option<Repeating>,
    /// Kernel numbers of the Alt keys that are down, and SysRq.
    alts: Vec<u16>,
    sysrq: bool,
    /// Ctrl+Alt+Backspace is [`Press::End`] (`mlem try`).
    ends: bool,
}

impl std::fmt::Debug for Keys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Keys").field("layouts", &self.layouts).finish_non_exhaustive()
    }
}

struct Repeating {
    key: Keycode,
    press: Press,
    next: Duration,
}

impl Keys {
    /// Never fails: a keymap that cannot be read becomes the US one, and a
    /// missing Compose table means that dead keys type nothing.
    pub fn new(from: Keymap) -> Self {
        // No includes and no environment: nothing is read but the text.
        let context = xkb::Context::new(xkb::CONTEXT_NO_DEFAULT_INCLUDES | xkb::CONTEXT_NO_ENVIRONMENT_NAMES);
        let compile = |text: String| {
            xkb::Keymap::new_from_string(&context, text, xkb::KEYMAP_FORMAT_TEXT_V1, xkb::KEYMAP_COMPILE_NO_FLAGS)
        };
        let (keymap, layouts) = match from.keymap.and_then(compile) {
            Some(keymap) => {
                let layouts = from.layouts.unwrap_or_default().split(',').map(|name| name.trim().to_owned()).collect();
                (keymap, layouts)
            }
            None => {
                warning!("the bundle has no keymap that xkbcommon can read: the keyboard is a US one");
                let keymap = compile(US.to_owned()).expect("the built-in keymap compiles");
                (keymap, vec!["us".to_owned()])
            }
        };
        info!("keyboard layouts: {}", layouts.join(","));
        let compose = match (from.compose, from.compose_locale) {
            (Some(table), Some(locale)) => {
                match compose::Table::new_from_buffer(
                    &context,
                    table,
                    &locale,
                    compose::FORMAT_TEXT_V1,
                    compose::COMPILE_NO_FLAGS,
                ) {
                    Ok(table) => Some(compose::State::new(&table, compose::STATE_NO_FLAGS)),
                    Err(()) => {
                        warning!(
                            "xkbcommon cannot read the bundle's Compose table for {locale}: dead keys type nothing"
                        );
                        None
                    }
                }
            }
            _ => {
                info!("the bundle has no Compose table: dead keys type nothing");
                None
            }
        };
        Self {
            state: xkb::State::new(&keymap),
            keymap,
            compose,
            layouts,
            repeat: KERNEL_REPEAT,
            repeating: None,
            alts: Vec::new(),
            sysrq: false,
            ends: false,
        }
    }

    /// For `mlem try`: Ctrl+Alt+Backspace ends it.
    pub fn end_with_ctrl_alt_backspace(&mut self) {
        self.ends = true;
    }

    /// The rate of the keyboards, as the kernel has it.
    pub fn set_repeat(&mut self, repeat: Repeat) {
        self.repeat = repeat;
    }

    /// `code` is the kernel's number for the key.
    pub fn press(&mut self, code: u16, now: Duration) -> Press {
        let key = Keycode::new(u32::from(code) + OFFSET);
        // Before the update: a lock does not change the key that sets it.
        let symbol = self.state.key_get_one_sym(key);
        let ctrl = self.is_active(key, xkb::MOD_NAME_CTRL);
        let alt = self.is_active(key, xkb::MOD_NAME_ALT);
        self.state.update_key(key, KeyDirection::Down);

        // The kernel's SysRq, which the grab keeps from it (docs/design/README.md, M0).
        if code == LEFT_ALT || code == RIGHT_ALT {
            self.alts.push(code);
        }
        if code == SYSRQ && !self.alts.is_empty() {
            self.sysrq = true;
            self.repeating = None;
            return Press::Nothing;
        }
        if self.sysrq && code != SYSRQ && !self.alts.contains(&code) {
            self.repeating = None;
            return mlem_core::sysrq::function(code).map_or(Press::Nothing, Press::SysRq);
        }

        let first = Keysym::XF86_Switch_VT_1.raw();
        if (first..first + 12).contains(&symbol.raw()) {
            self.repeating = None;
            return Press::SwitchVt(symbol.raw() - first + 1);
        }
        // With `terminate:ctrl_alt_bksp`, which systemd's kbd-model-map gives
        // the console's `us`, the key itself takes Ctrl and Alt: it is
        // Terminate_Server, and they count as used.
        let terminates = symbol == Keysym::Terminate_Server || (symbol == Keysym::BackSpace && ctrl && alt);
        if self.ends && terminates {
            self.repeating = None;
            return Press::End;
        }
        if matches!(symbol, Keysym::Delete | Keysym::KP_Delete) && ctrl && alt {
            self.repeating = None;
            return Press::CtrlAltDelete;
        }
        let (press, composed) = match self.composed(symbol) {
            Composed::Not => (self.meaning(symbol, ctrl), false),
            Composed::Yes(text) => (Press::Text(text), true),
            Composed::Partly => (Press::Nothing, false),
        };
        // Others go on while a modifier is pressed.
        if !symbol.is_modifier_key() {
            self.repeating = None;
        }
        // Enter would answer the next question too; Compose's result would
        // need the whole sequence again.
        let repeats = matches!(press, Press::Text(_) | Press::Edit(Edit::Erase)) && self.keymap.key_repeats(key);
        if repeats && self.repeat.period > 0 && !composed {
            let next = now + Duration::from_millis(self.repeat.delay.into());
            self.repeating = Some(Repeating { key, press: press.clone(), next });
        }
        press
    }

    pub fn release(&mut self, code: u16) {
        let key = Keycode::new(u32::from(code) + OFFSET);
        self.state.update_key(key, KeyDirection::Up);
        self.repeating.take_if(|repeating| repeating.key == key);
        self.alts.retain(|alt| *alt != code);
        if self.alts.is_empty() {
            self.sysrq = false;
        }
    }

    /// When the key that is held down acts again.
    pub fn next_repeat(&self) -> Option<Duration> {
        self.repeating.as_ref().map(|repeating| repeating.next)
    }

    /// What it does, if it is time: once, however late.
    pub fn repeated(&mut self, now: Duration) -> Option<Press> {
        let period = Duration::from_millis(self.repeat.period.into());
        let repeating = self.repeating.as_mut().filter(|repeating| repeating.next <= now)?;
        repeating.next = now + period;
        Some(repeating.press.clone())
    }

    /// The keyboards were grabbed or let go: nobody says which keys are
    /// released meanwhile. The locks and the layout stay.
    pub fn release_all(&mut self) {
        self.repeating = None;
        self.alts.clear();
        self.sysrq = false;
        if let Some(compose) = &mut self.compose {
            compose.reset();
        }
        let locked = self.state.serialize_mods(xkb::STATE_MODS_LOCKED);
        let layout = self.state.serialize_layout(xkb::STATE_LAYOUT_LOCKED);
        self.state = xkb::State::new(&self.keymap);
        self.state.update_mask(0, 0, locked, 0, 0, layout);
    }

    /// Takes the locks from a keyboard's lights, as the console left them.
    pub fn set_locks(&mut self, leds: Leds) {
        let mut locked = 0;
        for (on, name) in [(leds.caps_lock, xkb::MOD_NAME_CAPS), (leds.num_lock, xkb::MOD_NAME_NUM)] {
            if on {
                locked |= 1u32.checked_shl(self.keymap.mod_get_index(name)).unwrap_or(0);
            }
        }
        let layout = self.state.serialize_layout(xkb::STATE_LAYOUT_LOCKED);
        self.state.update_mask(0, 0, locked, 0, 0, layout);
    }

    pub fn caps_lock(&self) -> bool {
        self.state.mod_name_is_active(xkb::MOD_NAME_CAPS, xkb::STATE_MODS_LOCKED)
    }

    /// The active layout's short name, when there is more than one.
    pub fn layout(&self) -> Option<String> {
        if self.keymap.num_layouts() < 2 {
            return None;
        }
        let index = self.state.serialize_layout(xkb::STATE_LAYOUT_EFFECTIVE) as usize;
        let name = self.layouts.get(index).filter(|name| !name.is_empty()).cloned();
        Some(name.unwrap_or_else(|| self.keymap.layout_get_name(index as u32).to_owned()))
    }

    /// What every keyboard should have lit.
    pub fn leds(&self) -> Leds {
        Leds {
            caps_lock: self.state.led_name_is_active(xkb::LED_NAME_CAPS),
            num_lock: self.state.led_name_is_active(xkb::LED_NAME_NUM),
            scroll_lock: self.state.led_name_is_active(xkb::LED_NAME_SCROLL),
        }
    }

    /// Whether `modifier` counts for `key`: active, and not used up to
    /// choose its character, as AltGr's Ctrl+Alt is on some layouts.
    fn is_active(&self, key: Keycode, modifier: &str) -> bool {
        self.state.mod_name_is_active(modifier, xkb::STATE_MODS_EFFECTIVE)
            && !self.state.mod_index_is_consumed(key, self.keymap.mod_get_index(modifier))
    }

    fn meaning(&self, symbol: Keysym, ctrl: bool) -> Press {
        match symbol {
            Keysym::BackSpace => Press::Edit(Edit::Erase),
            Keysym::Return | Keysym::KP_Enter | Keysym::ISO_Enter => Press::Edit(Edit::Submit),
            Keysym::Escape => Press::Edit(Edit::Escape),
            Keysym::u | Keysym::U if ctrl => Press::Edit(Edit::Clear),
            _ if ctrl || symbol.is_modifier_key() => Press::Nothing,
            _ => char::from_u32(xkb::keysym_to_utf32(symbol))
                .filter(|c| *c != '\0' && !c.is_control())
                .map_or(Press::Nothing, |c| Press::Text(c.to_string())),
        }
    }

    /// Whether the key is part of a sequence such as a dead accent and its
    /// letter.
    fn composed(&mut self, symbol: Keysym) -> Composed {
        let Some(compose) = &mut self.compose else { return Composed::Not };
        if compose.feed(symbol) == compose::FeedResult::Ignored {
            return Composed::Not;
        }
        match compose.status() {
            compose::Status::Nothing => Composed::Not,
            compose::Status::Composing => Composed::Partly,
            compose::Status::Composed => Composed::Yes(compose.utf8().unwrap_or_default()),
            // No such sequence: the keys are lost, as they are elsewhere.
            compose::Status::Cancelled => Composed::Partly,
        }
    }
}

enum Composed {
    Not,
    Partly,
    Yes(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    // The kernel's numbers, named as on a keyboard of the United States.
    const ESC: u16 = 1;
    const DIGIT_3: u16 = 4;
    const BACKSPACE: u16 = 14;
    const Q: u16 = 16;
    const E: u16 = 18;
    const U: u16 = 22;
    const LEFT_BRACKET: u16 = 26;
    const ENTER: u16 = 28;
    const CTRL: u16 = 29;
    const A: u16 = 30;
    const SHIFT: u16 = 42;
    const B: u16 = 48;
    const CAPS_LOCK: u16 = 58;
    const F2: u16 = 60;
    const DELETE: u16 = 111;

    const MS: fn(u64) -> Duration = Duration::from_millis;

    /// The keymap and Compose table that `mlem bundle` would make, from
    /// the machine's own xkeyboard-config and libX11.
    fn keys(layout: &str, variant: &str, options: &str) -> Keys {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let options = (!options.is_empty()).then(|| options.to_owned());
        let keymap =
            xkb::Keymap::new_from_names(&context, "", "", layout, variant, options, xkb::KEYMAP_COMPILE_NO_FLAGS)
                .expect("the keymaps of xkeyboard-config");
        let compose = std::fs::read("/usr/share/X11/locale/en_US.UTF-8/Compose").ok();
        Keys::new(Keymap {
            keymap: Some(keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1)),
            layouts: Some(layout.to_owned()),
            compose_locale: compose.as_ref().map(|_| "en_US.UTF-8".to_owned()),
            compose,
        })
    }

    fn text(text: &str) -> Press {
        Press::Text(text.to_owned())
    }

    fn tap(keys: &mut Keys, codes: &[u16]) -> Vec<Press> {
        let mut presses = Vec::new();
        for code in codes {
            presses.push(keys.press(*code, MS(0)));
            keys.release(*code);
        }
        presses
    }

    #[test]
    fn letters_follow_the_layout() {
        assert_eq!(tap(&mut keys("us", "", ""), &[Q, A]), [text("q"), text("a")]);
        assert_eq!(tap(&mut keys("fr", "latin9", ""), &[Q, A, DIGIT_3]), [text("a"), text("q"), text("\"")]);
        let fallback = &mut Keys::new(Keymap::default());
        assert_eq!(tap(fallback, &[Q, A]), [text("q"), text("a")]);
        assert_eq!(fallback.layout(), None);
    }

    #[test]
    fn an_accent_waits_for_its_letter() {
        if !std::path::Path::new("/usr/share/X11/locale/en_US.UTF-8/Compose").exists() {
            return;
        }
        let mut french = keys("fr", "latin9", "");
        assert_eq!(tap(&mut french, &[LEFT_BRACKET, E]), [Press::Nothing, text("ê")]);
        french.press(SHIFT, MS(0));
        assert_eq!(french.press(LEFT_BRACKET, MS(0)), Press::Nothing);
        french.release(LEFT_BRACKET);
        french.release(SHIFT);
        assert_eq!(tap(&mut french, &[E]), [text("ë")]);
    }

    #[test]
    fn edits_and_commands() {
        let mut keys = keys("us", "", "");
        assert_eq!(
            tap(&mut keys, &[BACKSPACE, ENTER, ESC]),
            [Press::Edit(Edit::Erase), Press::Edit(Edit::Submit), Press::Edit(Edit::Escape)]
        );
        keys.press(CTRL, MS(0));
        assert_eq!(keys.press(U, MS(0)), Press::Edit(Edit::Clear));
        assert_eq!(keys.press(Q, MS(0)), Press::Nothing, "Ctrl+Q types nothing");
        keys.press(LEFT_ALT, MS(0));
        assert_eq!(keys.press(F2, MS(0)), Press::SwitchVt(2));
        assert_eq!(keys.press(DELETE, MS(0)), Press::CtrlAltDelete);
        assert_ne!(keys.press(BACKSPACE, MS(0)), Press::End, "only mlem try ends");
        keys.end_with_ctrl_alt_backspace();
        assert_eq!(keys.press(BACKSPACE, MS(0)), Press::End);
        keys.release_all();
        assert_eq!(tap(&mut keys, &[Q, BACKSPACE]), [text("q"), Press::Edit(Edit::Erase)]);

        // As systemd's kbd-model-map makes the console's `us`.
        let mut terminating = self::keys("us", "", "terminate:ctrl_alt_bksp");
        terminating.end_with_ctrl_alt_backspace();
        assert_eq!(tap(&mut terminating, &[BACKSPACE]), [Press::Edit(Edit::Erase)]);
        terminating.press(CTRL, MS(0));
        terminating.press(LEFT_ALT, MS(0));
        assert_eq!(terminating.press(BACKSPACE, MS(0)), Press::End);
    }

    #[test]
    fn alt_sysrq_and_a_key() {
        let mut keys = keys("fr", "", "");
        keys.press(LEFT_ALT, MS(0));
        assert_eq!(keys.press(SYSRQ, MS(0)), Press::Nothing);
        keys.release(SYSRQ);
        // By the key's place on a US keyboard, as the kernel does.
        assert_eq!(keys.press(B, MS(0)), Press::SysRq('b'));
        keys.release(B);
        assert_eq!(keys.press(Q, MS(0)), Press::SysRq('q'));
        keys.release(Q);
        keys.release(LEFT_ALT);
        assert_eq!(tap(&mut keys, &[B]), [text("b")]);
    }

    #[test]
    fn the_layout_switch_of_the_options() {
        let mut keys = keys("fr,us", "latin9,", "grp:alt_shift_toggle");
        assert_eq!(keys.layout().as_deref(), Some("fr"));
        keys.press(LEFT_ALT, MS(0));
        keys.press(SHIFT, MS(0));
        keys.release(SHIFT);
        keys.release(LEFT_ALT);
        assert_eq!(keys.layout().as_deref(), Some("us"));
        assert_eq!(tap(&mut keys, &[Q]), [text("q")]);
        keys.release_all();
        assert_eq!(keys.layout().as_deref(), Some("us"), "the layout stays");
    }

    #[test]
    fn caps_lock_and_its_light() {
        let mut keys = keys("us", "", "");
        assert!(!keys.caps_lock());
        tap(&mut keys, &[CAPS_LOCK]);
        assert!(keys.caps_lock() && keys.leds().caps_lock);
        assert_eq!(tap(&mut keys, &[A]), [text("A")]);
        keys.release_all();
        assert!(keys.caps_lock(), "a lock stays");
        let mut keys = self::keys("us", "", "");
        keys.set_locks(Leds { caps_lock: true, num_lock: true, scroll_lock: false });
        assert!(keys.caps_lock() && keys.leds().num_lock);
    }

    #[test]
    fn a_key_that_is_held_acts_again() {
        let mut keys = keys("us", "", "");
        keys.set_repeat(Repeat { delay: 400, period: 40 });
        keys.press(E, MS(0));
        assert_eq!(keys.next_repeat(), Some(MS(400)));
        assert_eq!(keys.repeated(MS(399)), None);
        assert_eq!(keys.repeated(MS(400)), Some(text("e")));
        assert_eq!(keys.next_repeat(), Some(MS(440)));
        assert_eq!(keys.repeated(MS(900)), Some(text("e")));
        assert_eq!(keys.repeated(MS(901)), None, "late, but not twice");
        keys.press(SHIFT, MS(0));
        assert!(keys.next_repeat().is_some(), "a modifier does not stop it");
        keys.release(E);
        assert_eq!(keys.next_repeat(), None);
        keys.press(BACKSPACE, MS(0));
        assert!(keys.next_repeat().is_some());
        keys.press(ENTER, MS(0));
        assert_eq!(keys.next_repeat(), None, "it would also answer the next question");
    }
}
