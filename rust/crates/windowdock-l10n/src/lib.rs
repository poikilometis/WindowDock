//! Language selection and lookup for the WindowDock desktop interface.

include!(concat!(env!("OUT_DIR"), "/catalogs.rs"));

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Locale(usize);

impl Locale {
    #[must_use]
    pub fn from_name(name: &str) -> Self {
        let tag = name.trim().replace('_', "-").to_ascii_lowercase();
        let mut parts = tag.split('-');
        let primary = parts.next().unwrap_or_default();
        let name = if primary == "zh" {
            let parts: Vec<_> = parts.collect();
            if !parts.contains(&"hans")
                && parts
                    .iter()
                    .any(|part| matches!(*part, "hant" | "tw" | "hk" | "mo" | "cht"))
            {
                "zh-Hant"
            } else {
                "zh-Hans"
            }
        } else {
            primary
        };
        Self(
            CATALOGS
                .iter()
                .position(|(tag, _)| *tag == name)
                .unwrap_or_default(),
        )
    }

    pub fn languages() -> impl ExactSizeIterator<Item = &'static str> {
        CATALOGS.iter().map(|(tag, _)| *tag)
    }

    #[must_use]
    pub fn name(self) -> &'static str {
        CATALOGS[self.0].0
    }

    pub fn get(self, key: &str) -> &str {
        let catalog = CATALOGS[self.0].1;
        catalog
            .binary_search_by_key(&key, |(key, _)| *key)
            .map_or(key, |index| catalog[index].1)
    }
}

#[cfg(test)]
mod tests {
    use super::Locale;

    #[test]
    fn locale_covers_all_supported_languages_and_display_aliases() {
        assert_eq!(Locale::languages().len(), 11);
        for (requested, expected) in [
            ("ru-RU", "ru"),
            ("en-US", "en"),
            ("de_CH", "de"),
            ("vi-VN", "vi"),
            ("es-MX", "es"),
            ("tr-TR", "tr"),
            ("ja-JP", "ja"),
            ("ko-KR", "ko"),
            ("th-TH", "th"),
            ("zh_CN", "zh-Hans"),
            ("zh-Hans-TW", "zh-Hans"),
            ("zh-HK", "zh-Hant"),
            ("zh-Hant-MO", "zh-Hant"),
            ("ar-SA", "en"),
        ] {
            let locale = Locale::from_name(requested);
            assert_eq!(locale.name(), expected);
            assert_ne!(locale.get("MainWindow.AddWindows"), "MainWindow.AddWindows");
        }
        assert_eq!(
            Locale::from_name("en").get("MainWindow.AddWindows"),
            "Add windows"
        );
    }
}
