//! The plain look's colours (docs/design/rendering.md, "The plain look"),
//! until `[plain]` in `mlem.toml` can change them (M4).
//!
//! None is grey, and none of their blends with black is a colour of the
//! kernel console's palette. A picture with a pixel of that palette shows
//! console text: that is how the VM's camera tells (docs/development/testing.md).

/// A colour, 8 bits a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

pub const BACKGROUND: Rgb = Rgb(0, 0, 0);
/// The disk's name, the dots, what is typed for a question.
pub const TEXT: Rgb = Rgb(226, 226, 234);
/// The field's border, its label, the layout, "Checking…".
pub const DIM: Rgb = Rgb(154, 154, 180);
/// "Wrong passphrase, try again".
pub const ERROR: Rgb = Rgb(240, 128, 112);
/// "Caps Lock is on".
pub const WARNING: Rgb = Rgb(245, 201, 122);

/// The kernel console's palette (`default_red` and the others in
/// drivers/tty/vt/vt.c), black left out.
pub const CONSOLE: [Rgb; 15] = [
    Rgb(0xaa, 0, 0),
    Rgb(0, 0xaa, 0),
    Rgb(0xaa, 0x55, 0),
    Rgb(0, 0, 0xaa),
    Rgb(0xaa, 0, 0xaa),
    Rgb(0, 0xaa, 0xaa),
    Rgb(0xaa, 0xaa, 0xaa),
    Rgb(0x55, 0x55, 0x55),
    Rgb(0xff, 0x55, 0x55),
    Rgb(0x55, 0xff, 0x55),
    Rgb(0xff, 0xff, 0x55),
    Rgb(0x55, 0x55, 0xff),
    Rgb(0xff, 0x55, 0xff),
    Rgb(0x55, 0xff, 0xff),
    Rgb(0xff, 0xff, 0xff),
];

/// `over` on `under` with `alpha` of 255, rounded: how the plain look
/// blends a glyph's edge.
pub fn mix(under: u8, over: u8, alpha: u8) -> u8 {
    let (under, over, alpha) = (u32::from(under), u32::from(over), u32::from(alpha));
    ((over * alpha + under * (255 - alpha) + 127) / 255) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_colour_looks_like_console_text() {
        for colour in [TEXT, DIM, ERROR, WARNING] {
            for alpha in 0..=255 {
                let blended = Rgb(mix(0, colour.0, alpha), mix(0, colour.1, alpha), mix(0, colour.2, alpha));
                assert!(!CONSOLE.contains(&blended), "{colour:?} at {alpha} is {blended:?}");
            }
        }
    }

    #[test]
    fn mixes_with_rounding() {
        assert_eq!((mix(0, 226, 255), mix(0, 226, 0), mix(10, 20, 128)), (226, 0, 15));
    }
}
