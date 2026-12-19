//! Alt+SysRq while the keyboards are grabbed (docs/design/README.md, "What
//! has to be tried first": the grab keeps SysRq from the kernel *(VM)*).
//! `mlemd` sees the keys and writes the function to `/proc/sysrq-trigger`,
//! but only one that `kernel.sysrq` allows: the trigger file itself allows
//! everything to root.

/// The function of a key pressed with Alt+SysRq: the kernel's
/// `sysrq_xlate`, which goes by the key's place on a US keyboard, whatever
/// the layout.
pub fn function(code: u16) -> Option<char> {
    const XLATE: &[u8; 0x36] = b"\0\x1b1234567890-=\x7f\tqwertyuiop[]\r\0asdfghjkl;'`\0\\zxcvbnm,./";
    let c = *XLATE.get(usize::from(code))?;
    (c.is_ascii_alphanumeric()).then_some(char::from(c))
}

/// Whether `kernel.sysrq` allows the function: 0 none, 1 all, otherwise a
/// mask of `SYSRQ_ENABLE_*` (the kernel's `Documentation/admin-guide/sysrq.rst`).
pub fn allowed(setting: u32, function: char) -> bool {
    match setting {
        0 => false,
        1 => true,
        // Help is shown whenever SysRq is on at all.
        _ if function == 'h' => true,
        mask => mask_of(function).is_some_and(|needed| mask & needed != 0),
    }
}

/// The `SYSRQ_ENABLE_*` bit a function needs. None for those whose bit is
/// not known here: they work only with `kernel.sysrq = 1`.
fn mask_of(function: char) -> Option<u32> {
    const LOG: u32 = 0x2;
    const KEYBOARD: u32 = 0x4;
    const DUMP: u32 = 0x8;
    const SYNC: u32 = 0x10;
    const REMOUNT: u32 = 0x20;
    const SIGNAL: u32 = 0x40;
    const BOOT: u32 = 0x80;
    const RTNICE: u32 = 0x100;
    Some(match function {
        '0'..='9' => LOG,
        'k' | 'r' => KEYBOARD,
        'c' | 'd' | 'l' | 'm' | 'p' | 'q' | 't' | 'w' | 'z' => DUMP,
        's' => SYNC,
        'u' => REMOUNT,
        'e' | 'f' | 'i' | 'j' => SIGNAL,
        'b' | 'o' => BOOT,
        'n' => RTNICE,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_places_on_a_us_keyboard() {
        // KEY_H, KEY_S, KEY_B, KEY_1, KEY_Q
        assert_eq!([35, 31, 48, 2, 16].map(function), [Some('h'), Some('s'), Some('b'), Some('1'), Some('q')]);
        // KEY_ESC, KEY_ENTER, KEY_SEMICOLON, KEY_SYSRQ
        assert_eq!([1, 28, 39, 99].map(function), [None; 4]);
    }

    #[test]
    fn follows_kernel_sysrq() {
        // Arch's default: sync only.
        assert!(allowed(16, 's') && allowed(16, 'h'));
        assert!(!allowed(16, 'b') && !allowed(16, 'g'));
        assert!(allowed(1, 'b') && allowed(1, 'g'));
        assert!(!allowed(0, 'h'));
        assert!(allowed(0x80 | 0x10, 'b') && allowed(0x80, 'o'));
    }
}
