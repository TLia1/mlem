//! What the kernel's uevents say (docs/design/rendering.md, "Finding the
//! screens", and docs/design/input.md, "Keyboards"). `mlem_sys::uevent`
//! receives them; only those from the kernel itself are read here.
//!
//! ```text
//! add@/devices/pci0000:00/0000:00:01.0/drm/card1\0ACTION=add\0DEVPATH=…\0SUBSYSTEM=drm\0DEVNAME=dri/card1\0…
//! ```

/// A device that `mlemd` cares about, by its name under `/dev`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Device {
    /// `dri/cardN`.
    Card(String),
    /// `input/eventN`.
    Input(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Added,
    Removed,
    /// For a card: its connectors may have changed (`HOTPLUG=1`).
    Changed,
}

/// What a uevent is about: none for most, and [`Uevent::Lost`] when
/// messages were lost and every device has to be looked at again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Uevent {
    Device(Change, Device),
    Lost,
}

/// Reads one message. An empty one stands for messages that were lost.
pub fn parse(message: &[u8]) -> Option<Uevent> {
    if message.is_empty() {
        return Some(Uevent::Lost);
    }
    let mut fields = message.split(|&b| b == 0).filter_map(|field| std::str::from_utf8(field).ok());
    // `action@devpath` first.
    fields.next()?.split_once('@')?;
    let (mut action, mut subsystem, mut name) = (None, None, None);
    for field in fields {
        let Some((key, value)) = field.split_once('=') else { continue };
        match key {
            "ACTION" => action = Some(value),
            "SUBSYSTEM" => subsystem = Some(value),
            "DEVNAME" => name = Some(value),
            _ => {}
        }
    }
    let change = match action? {
        "add" => Change::Added,
        "remove" => Change::Removed,
        "change" => Change::Changed,
        _ => return None,
    };
    let name = name?.trim_start_matches("/dev/");
    if name.contains("..") {
        return None;
    }
    let device = match subsystem? {
        "drm" if is_numbered(name, "dri/card") => Device::Card(name.to_owned()),
        "input" if is_numbered(name, "input/event") => Device::Input(name.to_owned()),
        _ => return None,
    };
    Some(Uevent::Device(change, device))
}

/// `dri/card1` for the prefix `dri/card`; not `dri/card1-HDMI-A-1`.
pub fn is_numbered(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix).is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(fields: &[&str]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for field in fields {
            bytes.extend_from_slice(field.as_bytes());
            bytes.push(0);
        }
        bytes
    }

    #[test]
    fn reads_cards_and_keyboards() {
        let card = message(&[
            "add@/devices/pci0000:00/0000:00:01.0/drm/card1",
            "ACTION=add",
            "DEVPATH=/devices/pci0000:00/0000:00:01.0/drm/card1",
            "SUBSYSTEM=drm",
            "MINOR=1",
            "MAJOR=226",
            "DEVNAME=dri/card1",
            "DEVTYPE=drm_minor",
            "SEQNUM=2032",
        ]);
        assert_eq!(parse(&card), Some(Uevent::Device(Change::Added, Device::Card("dri/card1".into()))));
        let keyboard = message(&[
            "remove@/devices/virtual/input/input3/event3",
            "ACTION=remove",
            "SUBSYSTEM=input",
            "DEVNAME=input/event3",
        ]);
        assert_eq!(parse(&keyboard), Some(Uevent::Device(Change::Removed, Device::Input("input/event3".into()))));
        let hotplug = message(&[
            "change@/devices/x/drm/card0",
            "ACTION=change",
            "SUBSYSTEM=drm",
            "DEVNAME=dri/card0",
            "HOTPLUG=1",
        ]);
        assert_eq!(parse(&hotplug), Some(Uevent::Device(Change::Changed, Device::Card("dri/card0".into()))));
        assert_eq!(parse(b""), Some(Uevent::Lost));
    }

    #[test]
    fn ignores_the_rest() {
        let connector = message(&["add@/devices/x/drm/card1/card1-Virtual-1", "ACTION=add", "SUBSYSTEM=drm"]);
        assert_eq!(parse(&connector), None);
        let render =
            message(&["add@/devices/x/drm/renderD128", "ACTION=add", "SUBSYSTEM=drm", "DEVNAME=dri/renderD128"]);
        assert_eq!(parse(&render), None);
        let mouse =
            message(&["add@/devices/x/input/input4/mouse0", "ACTION=add", "SUBSYSTEM=input", "DEVNAME=input/mouse0"]);
        assert_eq!(parse(&mouse), None);
        let sneaky = message(&["add@/x", "ACTION=add", "SUBSYSTEM=input", "DEVNAME=input/event../../x"]);
        assert_eq!(parse(&sneaky), None);
        assert_eq!(parse(b"libudev\0\xfe\xed"), None);
        assert_eq!(parse(b"no-at-sign\0ACTION=add\0"), None);
    }
}
