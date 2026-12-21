//! The language of what the theme says: the one of `/etc/locale.conf`
//! (docs/design/themes.md, "Translations"). Mrrp's, read the same way.

use crate::env_file;

/// A language, for texts that a file has in several.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Locale {
    /// What a translation may be marked with, the best first.
    tags: Vec<String>,
}

impl Locale {
    /// What `/etc/locale.conf` calls the language of messages: `LC_MESSAGES`,
    /// or `LANG` without it. None if nobody has set either.
    pub fn name_in(locale_conf: &str) -> Option<String> {
        ["LC_MESSAGES", "LANG"].iter().find_map(|key| env_file::get(locale_conf, key).filter(|name| !name.is_empty()))
    }

    /// From `fr_FR.UTF-8` or `sr_RS@latin`. `C` and `POSIX` have no
    /// translations.
    pub fn from_name(name: &str) -> Self {
        let (rest, modifier) = name.split_once('@').map_or((name, None), |(rest, modifier)| (rest, Some(modifier)));
        let rest = rest.split('.').next().unwrap_or_default();
        let language = rest.split('_').next().unwrap_or_default();
        if matches!(language, "" | "C" | "POSIX") {
            return Self::default();
        }
        let bases = if rest == language { vec![rest] } else { vec![rest, language] };
        let mut tags = Vec::new();
        for base in bases {
            tags.extend(modifier.map(|modifier| format!("{base}@{modifier}")));
            tags.push(base.to_owned());
        }
        Self { tags }
    }

    /// The names that a translation may have, such as `fr_FR` and then `fr`.
    /// None if the texts are to stay as they are.
    pub fn tags(&self) -> &[String] {
        &self.tags
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_locale_has_the_names_of_its_translations() {
        let tags = |name: &str| Locale::from_name(name).tags().to_vec();
        assert_eq!(tags("fr_FR.UTF-8"), ["fr_FR", "fr"]);
        assert_eq!(tags("de"), ["de"]);
        assert_eq!(tags("sr_RS.UTF-8@latin"), ["sr_RS@latin", "sr_RS", "sr@latin", "sr"]);
        assert_eq!(tags("sr@latin"), ["sr@latin", "sr"]);
        for none in ["C", "C.UTF-8", "POSIX", ""] {
            assert_eq!(tags(none), [""; 0], "{none}");
        }
        let conf = "LANG=en_GB.UTF-8\nLC_MESSAGES=\"pt_BR.UTF-8\"\n";
        assert_eq!(Locale::name_in(conf).as_deref(), Some("pt_BR.UTF-8"));
        assert_eq!(Locale::name_in("LANG=fr_FR.UTF-8\nLC_MESSAGES=\n").as_deref(), Some("fr_FR.UTF-8"));
        assert_eq!(Locale::name_in("# nothing\n"), None);
    }
}
