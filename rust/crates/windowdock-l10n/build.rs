use std::{collections::BTreeMap, env, fs, io, path::PathBuf};

use serde::Deserialize;

const LANGUAGES: [&str; 11] = [
    "en", "ru", "es", "vi", "zh-Hant", "zh-Hans", "th", "ja", "ko", "de", "tr",
];

#[derive(Deserialize)]
struct Catalog {
    #[serde(rename = "data")]
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "@name")]
    key: String,
    value: String,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let source =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../src/WindowDock.Core/Resources");
    let mut output = String::new();
    let mut default_keys = Vec::new();
    for (index, language) in LANGUAGES.iter().enumerate() {
        let name = if *language == "en" {
            "Strings.resx".to_owned()
        } else {
            format!("Strings.{language}.resx")
        };
        let path = source.join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        let data = fs::read_to_string(&path)?;
        let source: Catalog = quick_xml::de::from_str(&data)?;
        let mut entries = BTreeMap::new();
        for entry in source.entries {
            if entries.insert(entry.key, entry.value).is_some() {
                return Err(
                    io::Error::other(format!("Duplicate string in {}", path.display())).into(),
                );
            }
        }
        if index == 0 {
            default_keys = entries.keys().cloned().collect();
        } else if entries.keys().ne(default_keys.iter()) {
            return Err(
                io::Error::other(format!("Catalog keys differ in {}", path.display())).into(),
            );
        }
        output.push_str(&format!("const CATALOG_{index}: &[(&str, &str)] = &[\n"));
        for (key, value) in entries {
            output.push_str(&format!("    ({key:?}, {value:?}),\n"));
        }
        output.push_str("];\n");
    }
    output.push_str("const CATALOGS: &[(&str, &[(&str, &str)])] = &[\n");
    for (index, language) in LANGUAGES.iter().enumerate() {
        output.push_str(&format!("    ({language:?}, CATALOG_{index}),\n"));
    }
    output.push_str("];\n");
    let destination = PathBuf::from(
        env::var_os("OUT_DIR").ok_or_else(|| io::Error::other("Cargo did not supply OUT_DIR"))?,
    );
    fs::write(destination.join("catalogs.rs"), output)?;
    Ok(())
}
