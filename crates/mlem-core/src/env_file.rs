//! Files of `KEY=value` lines, as `/etc/vconsole.conf` and
//! `/etc/locale.conf` are (docs/design/input.md, "Keymap"), read the way
//! systemd reads them: `#` starts a comment, values may be quoted.

/// The value of `key`, the last one if it is there more than once.
pub fn get(text: &str, key: &str) -> Option<String> {
    let mut found = None;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((name, value)) = line.split_once('=') else { continue };
        if name.trim() == key {
            found = Some(unquote(value.trim()));
        }
    }
    found
}

fn unquote(value: &str) -> String {
    let mut out = String::new();
    let mut chars = value.chars();
    let mut quote = None;
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(open), c) if c == open => quote = None,
            (Some('"') | None, '\\') => out.extend(chars.next()),
            (None, '#') if out.is_empty() || out.ends_with(' ') => break,
            (None, c) if c.is_whitespace() => {
                if !out.is_empty() {
                    out.push(' ');
                }
            }
            (_, c) => out.push(c),
        }
    }
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_vconsole_conf() {
        let text = "# Written by systemd-localed\nKEYMAP=fr\nXKBLAYOUT=\"fr,us\"\nXKBVARIANT='latin9,'\n\
                    XKBOPTIONS=grp:alt_shift_toggle # the switch\nKEYMAP=fr-latin9\n";
        assert_eq!(get(text, "XKBLAYOUT").as_deref(), Some("fr,us"));
        assert_eq!(get(text, "XKBVARIANT").as_deref(), Some("latin9,"));
        assert_eq!(get(text, "XKBOPTIONS").as_deref(), Some("grp:alt_shift_toggle"));
        assert_eq!(get(text, "KEYMAP").as_deref(), Some("fr-latin9"));
        assert_eq!(get(text, "XKBMODEL"), None);
        assert_eq!(get("LANG=\"de_DE.UTF-8\"", "LANG").as_deref(), Some("de_DE.UTF-8"));
        assert_eq!(get("LANG=a\\\"b", "LANG").as_deref(), Some("a\"b"));
    }
}
