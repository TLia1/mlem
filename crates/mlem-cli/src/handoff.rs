//! The bridge frame's pictures for the bundle (docs/design/handoff.md,
//! "What Catnip hands over"): the files Catnip's theme draws at the
//! handoff, as `catnipctl handoff` names them, decoded here once, so that
//! `mlemd` decodes no theme file. Each is checked against the SHA-256
//! Catnip gives, which is the one Catnip writes into its variable.
//!
//! A picture is taken only if its decoding leaves no choice: a PNG with 8
//! bits per channel or a palette, and no `tRNS` chunk outside a palette.
//! Catnip refuses the others too.

use std::path::Path;
use std::process::Command;

use mlem_core::bundle::names;
use mlem_core::picture::Picture;
use mlem_core::sha256;
use toml::de::{DeTable, DeValue};

/// The largest picture file read.
const MAX_FILE: u64 = 16 << 20;

/// A picture `catnipctl handoff` names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    pub file: String,
    pub sha256: [u8; 32],
}

/// Asks `catnipctl handoff` which pictures Catnip draws, and decodes them
/// for the bundle: each with its entry's name. Without Catnip, there are
/// none, and that is no problem.
pub fn pictures(catnipctl: &str, esp: Option<&Path>, notes: &mut Vec<String>) -> Vec<(String, Vec<u8>)> {
    let mut command = Command::new(catnipctl);
    command.arg("handoff");
    if let Some(esp) = esp {
        command.arg("--esp").arg(esp);
    }
    let output = match command.output() {
        Ok(output) if output.status.success() => output,
        Ok(output) => {
            let said = String::from_utf8_lossy(&output.stderr);
            notes.push(format!("{catnipctl} handoff: {}: no picture of Catnip's", said.trim()));
            return Vec::new();
        }
        // No Catnip, or another boot loader.
        Err(_) => return Vec::new(),
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let (mode, named) = match read_report(&text) {
        Ok(found) => found,
        Err(e) => {
            notes.push(format!("{catnipctl} handoff: {e}"));
            return Vec::new();
        }
    };
    notes.push(format!("Catnip's handoff: {mode}, {} pictures", named.len()));
    named.iter().filter_map(|named| bundled(named, notes)).collect()
}

/// `display.handoff` and the pictures, from `catnipctl handoff`'s TOML.
pub fn read_report(text: &str) -> Result<(String, Vec<Named>), String> {
    let (table, errors) = DeTable::parse_recoverable(text);
    if let Some(error) = errors.first() {
        return Err(error.message().lines().collect::<Vec<_>>().join(", "));
    }
    let table = table.get_ref();
    let mode = match table.get("handoff").map(|value| value.get_ref()) {
        Some(DeValue::String(mode)) => mode.to_string(),
        _ => return Err("it does not say `handoff`".to_owned()),
    };
    let mut named = Vec::new();
    if let Some(DeValue::Array(pictures)) = table.get("picture").map(|value| value.get_ref()) {
        for picture in pictures {
            let DeValue::Table(picture) = picture.get_ref() else { continue };
            let text = |key: &str| match picture.get(key).map(|value| value.get_ref()) {
                Some(DeValue::String(text)) => Some(text.to_string()),
                _ => None,
            };
            let (Some(file), Some(sha)) = (text("file"), text("sha256")) else {
                return Err("a [[picture]] without `file` or `sha256`".to_owned());
            };
            let sha256 = sha256::from_hex(&sha).ok_or_else(|| format!("{file}: {sha:?} is not a SHA-256"))?;
            named.push(Named { file, sha256 });
        }
    }
    Ok((mode, named))
}

/// The picture decoded for the bundle, if it is the file Catnip hashed.
fn bundled(named: &Named, notes: &mut Vec<String>) -> Option<(String, Vec<u8>)> {
    let bytes = match std::fs::metadata(&named.file).and_then(|meta| {
        if meta.len() > MAX_FILE {
            return Err(std::io::Error::other(format!("larger than {} MiB", MAX_FILE >> 20)));
        }
        std::fs::read(&named.file)
    }) {
        Ok(bytes) => bytes,
        Err(e) => {
            notes.push(format!("{}: {e}: left out", named.file));
            return None;
        }
    };
    if sha256::digest(&bytes) != named.sha256 {
        notes.push(format!("{}: not the file catnipctl hashed: left out", named.file));
        return None;
    }
    match decode(&bytes) {
        Ok(picture) => {
            notes.push(format!("handoff picture: {}, {}x{}", named.file, picture.width, picture.height));
            Some((format!("{}{}", names::HANDOFF, sha256::hex(&named.sha256)), picture.to_bundle()))
        }
        Err(e) => {
            notes.push(format!("{}: {e}: left out", named.file));
            None
        }
    }
}

/// A PNG as Catnip decodes it for the handoff: straight RGBA.
pub fn decode(bytes: &[u8]) -> Result<Picture, String> {
    const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    if !bytes.starts_with(SIGNATURE) || bytes.len() < 33 || &bytes[12..16] != b"IHDR" {
        return Err("not a PNG file".to_owned());
    }
    let (depth, colour_type) = (bytes[24], bytes[25]);
    let indexed = colour_type == 3;
    if !indexed && depth != 8 {
        return Err(format!("{depth} bits per channel: the handoff takes 8"));
    }
    if !indexed && has_chunk(bytes, b"tRNS") {
        return Err("a tRNS chunk outside a palette: give the picture an alpha channel".to_owned());
    }
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    Picture::new(width, height, rgba.into_raw()).ok_or_else(|| format!("{width}x{height} is too large"))
}

/// Whether a PNG file has a chunk of that type before its image data.
fn has_chunk(png: &[u8], kind: &[u8; 4]) -> bool {
    let mut at = 8;
    while let Some(head) = png.get(at..at + 8) {
        let length = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        if &head[4..8] == kind {
            return true;
        }
        if &head[4..8] == b"IDAT" {
            return false;
        }
        at = at.saturating_add(12).saturating_add(length);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PNG of RGBA pixels, through the `image` crate.
    fn png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_raw(width, height, rgba.to_vec())
            .unwrap()
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn catnips_report() {
        let text = "handoff = \"image\"\ntheme = \"mine\"\ncolor = \"#102030\"\n\n[[picture]]\nscale = 1\n\
                    file = \"/efi/EFI/catnip/themes/mine/logo.png\"\nsize = [1, 1]\nsha256 = \""
            .to_owned()
            + &"ab".repeat(32)
            + "\"\n\n[last_boot]\nmode = [800, 600]\n";
        let (mode, named) = read_report(&text).unwrap();
        assert_eq!(mode, "image");
        assert_eq!(named, [Named { file: "/efi/EFI/catnip/themes/mine/logo.png".into(), sha256: [0xab; 32] }]);
        assert!(read_report("handoff = \"image\"\n[[picture]]\nfile = \"x\"\n").is_err());
        assert_eq!(read_report("handoff = \"firmware\"\n").unwrap(), ("firmware".into(), Vec::new()));
    }

    #[test]
    fn eight_bits_only() {
        let file = png(2, 1, &[255, 0, 0, 255, 0, 0, 255, 128]);
        let picture = decode(&file).unwrap();
        assert_eq!((picture.width, picture.height, &picture.rgba[..]), (2, 1, &[255, 0, 0, 255, 0, 0, 255, 128][..]));
        let mut sixteen = file.clone();
        sixteen[24] = 16;
        assert!(decode(&sixteen).unwrap_err().contains("16 bits"));
        assert!(decode(b"BM").is_err());
    }

    #[test]
    fn the_file_catnip_hashed() {
        let dir = std::env::temp_dir().join(format!("mlem-handoff-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("logo.png");
        let file = png(1, 1, &[1, 2, 3, 4]);
        std::fs::write(&path, &file).unwrap();
        let mut notes = Vec::new();
        let named = Named { file: path.to_string_lossy().into(), sha256: sha256::digest(&file) };
        let (name, bytes) = bundled(&named, &mut notes).unwrap();
        assert_eq!(name, format!("handoff/{}", sha256::hex(&named.sha256)));
        assert_eq!(Picture::from_bundle(&bytes).unwrap().rgba, [1, 2, 3, 4]);
        let wrong = Named { sha256: [0; 32], ..named };
        assert_eq!(bundled(&wrong, &mut notes), None);
        assert!(notes.last().unwrap().contains("not the file catnipctl hashed"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
