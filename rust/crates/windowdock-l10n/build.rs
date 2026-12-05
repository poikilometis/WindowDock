use std::{collections::BTreeMap, env, fmt, fmt::Write, fs, io, path::PathBuf};

use serde::{
    Deserialize, Deserializer,
    de::{Error, MapAccess, Visitor},
};

const LANGUAGES: [&str; 11] = [
    "en", "ru", "es", "vi", "zh-Hant", "zh-Hans", "th", "ja", "ko", "de", "tr",
];

struct Catalog(BTreeMap<String, String>);

impl<'de> Deserialize<'de> for Catalog {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct CatalogVisitor;

        impl<'de> Visitor<'de> for CatalogVisitor {
            type Value = Catalog;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an object of unique message keys and their translations")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Catalog, M::Error> {
                let mut entries = BTreeMap::new();
                while let Some((key, value)) = map.next_entry::<String, String>()? {
                    match entries.entry(key) {
                        std::collections::btree_map::Entry::Vacant(slot) => {
                            slot.insert(value);
                        }
                        std::collections::btree_map::Entry::Occupied(slot) => {
                            return Err(M::Error::custom(format_args!(
                                "duplicate key {:?}",
                                slot.key()
                            )));
                        }
                    }
                }
                Ok(Catalog(entries))
            }
        }

        deserializer.deserialize_map(CatalogVisitor)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("locales");
    let mut output = String::new();
    let mut default_keys = Vec::new();
    for (index, language) in LANGUAGES.iter().enumerate() {
        let path = source.join(format!("{language}.json"));
        println!("cargo:rerun-if-changed={}", path.display());
        let data = fs::read_to_string(&path)?;
        let Catalog(entries) = serde_json::from_str(&data).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}: {error}", path.display()),
            )
        })?;
        if index == 0 {
            default_keys = entries.keys().cloned().collect();
        } else if entries.keys().ne(default_keys.iter()) {
            return Err(
                io::Error::other(format!("Catalog keys differ in {}", path.display())).into(),
            );
        }
        writeln!(
            output,
            "const CATALOG_{index}: &[&str; MESSAGE_KEYS.len()] = &["
        )?;
        for value in entries.into_values() {
            writeln!(output, "    {value:?},")?;
        }
        output.push_str("];\n");
    }
    output.push_str("const MESSAGE_KEYS: &[&str] = &[\n");
    for key in default_keys {
        writeln!(output, "    {key:?},")?;
    }
    output.push_str("];\nconst CATALOGS: &[(&str, &[&str])] = &[\n");
    for (index, language) in LANGUAGES.iter().enumerate() {
        writeln!(output, "    ({language:?}, CATALOG_{index}),")?;
    }
    output.push_str("];\n");
    let destination = PathBuf::from(
        env::var_os("OUT_DIR").ok_or_else(|| io::Error::other("Cargo did not supply OUT_DIR"))?,
    );
    fs::write(destination.join("catalogs.rs"), output)?;
    Ok(())
}
