//! EFI variables, through `efivarfs` (docs/design/handoff.md, "What Catnip
//! hands over"). M0 found it mounted at `/sys/firmware/efi/efivars` before
//! `mlem.service` starts *(VM)*.

use std::io;

use crate::dir::Dir;

/// A variable is at most this large here: Catnip's is 72 bytes.
const LIMIT: usize = 4096;

/// A variable's attributes and contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variable {
    /// `EFI_VARIABLE_*`: 1 non-volatile, 2 boot service access, 4 runtime access.
    pub attributes: u32,
    pub data: Vec<u8>,
}

/// Reads `NAME-GUID` from the directory of `efivarfs`. None if there is no
/// such variable.
pub fn read(efivars: &Dir, name: &str, guid: &str) -> io::Result<Option<Variable>> {
    match efivars.read(&format!("{name}-{guid}"), LIMIT) {
        Ok(bytes) => Ok(parse(&bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// `efivarfs` puts the attributes, 4 bytes, before the contents.
fn parse(bytes: &[u8]) -> Option<Variable> {
    let (attributes, data) = bytes.split_first_chunk::<4>()?;
    Some(Variable { attributes: u32::from_le_bytes(*attributes), data: data.to_vec() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_attributes_come_first() {
        let variable = parse(&[6, 0, 0, 0, 1, 2]).unwrap();
        assert_eq!(variable, Variable { attributes: 6, data: vec![1, 2] });
        assert_eq!(parse(&[6, 0, 0]), None);
    }
}
