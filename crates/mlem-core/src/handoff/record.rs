//! The handoff record, `/run/mlem/handoff.toml`, which `mlemd` writes when
//! it is deactivated and deletes at `quit` (docs/design/handoff.md, "To the
//! display manager"): for each output, its mode, the bridge frame, and the
//! file beside it with Mlem's last frame, as raw `XRGB8888`. A display
//! manager's theme can start from that picture.
//!
//! ```toml
//! version = 1
//!
//! [[outputs]]
//! connector = "Virtual-1"
//! mode = [1280, 800]
//! frame = "frame-1.xrgb"
//! bridge = "catnip"
//! color = "#1e1e2e"
//! picture = [540, 300, 200, 200]
//! ```

use super::{Bridge, hex};
use crate::config::quoted;

/// The record's file, in `/run/mlem`.
pub const FILE: &str = "handoff.toml";

/// One output, as Mlem leaves it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// The connector's name, such as `eDP-1`.
    pub connector: String,
    pub mode: (u32, u32),
    /// The file with its last frame, in the same folder, if it could be written.
    pub frame: Option<String>,
    pub bridge: Bridge,
}

/// The name of the file with an output's last frame.
pub fn frame_file(output: u32) -> String {
    format!("frame-{output}.xrgb")
}

/// Whether a file in `/run/mlem` belongs to the record: the record and the frames.
pub fn is_record_file(name: &str) -> bool {
    name == FILE || (name.starts_with("frame-") && name.ends_with(".xrgb"))
}

pub fn to_toml(outputs: &[Output]) -> String {
    let mut text = String::from(
        "# Written by mlemd when the display manager took over, and deleted at quit\n\
         # (Mlem's docs/design/handoff.md, \"To the display manager\").\n\
         version = 1\n",
    );
    for output in outputs {
        text.push_str(&format!(
            "\n[[outputs]]\nconnector = {}\nmode = [{}, {}]\n",
            quoted(&output.connector),
            output.mode.0,
            output.mode.1
        ));
        if let Some(frame) = &output.frame {
            text.push_str(&format!("frame = {}\n", quoted(frame)));
        }
        text.push_str(&format!(
            "bridge = \"{}\"\ncolor = \"{}\"\n",
            output.bridge.source.name(),
            hex(output.bridge.colour)
        ));
        if let Some((_, rect)) = output.bridge.place(output.mode) {
            text.push_str(&format!("picture = [{}, {}, {}, {}]\n", rect.x, rect.y, rect.width, rect.height));
        }
    }
    text
}
