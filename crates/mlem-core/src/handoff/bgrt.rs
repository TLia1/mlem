//! The firmware's logo, as ACPI's Boot Graphics Resource Table describes it
//! and Linux shows it in `/sys/firmware/acpi/bgrt`: `status`, `xoffset`
//! and `yoffset` as decimal numbers, and `image`, a BMP
//! (docs/design/handoff.md, "The bridge frame").

/// What the BGRT says of the logo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bgrt {
    /// Status bit 0: the logo is on screen now.
    pub displayed: bool,
    /// Status bits 1 and 2: the logo was drawn turned by 90°, 180° or 270°.
    pub turned: bool,
    pub x: u32,
    pub y: u32,
}

impl Bgrt {
    /// From the files' contents. None if one is not a number.
    pub fn parse(status: &str, xoffset: &str, yoffset: &str) -> Option<Self> {
        let number = |text: &str| text.trim().parse::<u32>().ok();
        let status = number(status)?;
        Some(Self { displayed: status & 1 != 0, turned: status & 0b110 != 0, x: number(xoffset)?, y: number(yoffset)? })
    }

    /// Why the logo cannot be taken to be where the table says, if it cannot.
    pub fn doubt(&self) -> Option<&'static str> {
        if !self.displayed {
            Some("its status says the logo is not on screen")
        } else if self.turned {
            Some("its logo is turned")
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_files() {
        let bgrt = Bgrt::parse("1\n", "540\n", "250\n").unwrap();
        assert_eq!(bgrt, Bgrt { displayed: true, turned: false, x: 540, y: 250 });
        assert_eq!(bgrt.doubt(), None);
        // The laptop's: status 0, at 0,0 (docs/design/handoff.md).
        assert!(Bgrt::parse("0", "0", "0").unwrap().doubt().is_some());
        assert!(Bgrt::parse("3", "0", "0").unwrap().doubt().is_some());
        assert_eq!(Bgrt::parse("1", "-4", "0"), None);
    }
}
