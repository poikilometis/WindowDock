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
        MESSAGE_KEYS
            .binary_search(&key)
            .map_or(key, |index| CATALOGS[self.0].1[index])
    }

    pub fn columns(self, count: usize) -> String {
        let key = if self.name() == "ru" {
            match (count % 10, count % 100) {
                (1, last_two) if last_two != 11 => "Counts.Columns.One",
                (2..=4, last_two) if !(12..=14).contains(&last_two) => "Counts.Columns.Few",
                _ => "MainWindowCommands.Columns",
            }
        } else if count == 1 {
            "Counts.Columns.One"
        } else {
            "MainWindowCommands.Columns"
        };
        self.get(key).replace("{0}", &count.to_string())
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

    #[test]
    fn column_count_uses_the_local_plural_form() {
        let russian = Locale::from_name("ru");
        for (count, label) in [
            (1, "1 столбец"),
            (2, "2 столбца"),
            (5, "5 столбцов"),
            (11, "11 столбцов"),
            (12, "12 столбцов"),
            (21, "21 столбец"),
        ] {
            assert_eq!(russian.columns(count), label);
        }
        assert_eq!(Locale::default().columns(1), "1 column");
        assert_eq!(Locale::default().columns(2), "2 columns");
    }
}
