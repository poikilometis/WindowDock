use std::{fs, io::Read, path::PathBuf, sync::Arc};

use eframe::egui::{Context, FontData, FontDefinitions};
use skrifa::MetadataProvider as _;
use windowdock_l10n::Locale;

pub(super) fn configure(context: &Context, locale: Locale) {
    let (language, sample) = match locale.name() {
        "zh-Hans" => ("zh-cn", '简'),
        "zh-Hant" => ("zh-tw", '體'),
        "ja" => ("ja", 'あ'),
        "ko" => ("ko", '한'),
        "th" => ("th", 'ก'),
        _ => return,
    };
    let Some((path, index)) = system_font(language) else {
        return;
    };
    const MAX_BYTES: u64 = 64 * 1024 * 1024;
    let Ok(file) = fs::File::open(path) else {
        return;
    };
    if !file
        .metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() <= MAX_BYTES)
    {
        return;
    }
    let mut bytes = Vec::new();
    if file.take(MAX_BYTES + 1).read_to_end(&mut bytes).is_err() || bytes.len() as u64 > MAX_BYTES {
        return;
    }
    if !skrifa::FontRef::from_index(&bytes, index)
        .is_ok_and(|font| font.charmap().map(sample).is_some())
    {
        return;
    }
    let mut font = FontData::from_owned(bytes);
    font.index = index;
    let name = format!("system-{language}");
    let mut definitions = FontDefinitions::default();
    definitions.font_data.insert(name.clone(), Arc::new(font));
    for fallback in definitions.families.values_mut() {
        fallback.push(name.clone());
    }
    context.set_fonts(definitions);
}

#[cfg(target_os = "linux")]
fn system_font(language: &str) -> Option<(PathBuf, u32)> {
    let output = std::process::Command::new("fc-match")
        .args([
            "--format",
            "%{index}\n%{file}",
            &format!("sans:lang={language}"),
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let output = std::str::from_utf8(&output.stdout).ok()?;
    let (index, path) = output.split_once('\n')?;
    let path = PathBuf::from(path);
    // Fontconfig packs the variation instance into the upper half of the index.
    let index = index.parse::<u32>().ok()? & 0xFFFF;
    path.is_absolute().then_some((path, index))
}

#[cfg(target_os = "macos")]
fn system_font(language: &str) -> Option<(PathBuf, u32)> {
    let names: &[&str] = match language {
        "zh-cn" => &["STHeiti Light.ttc", "PingFang.ttc"],
        "zh-tw" => &["STHeiti Medium.ttc", "PingFang.ttc"],
        "ja" => &["ヒラギノ角ゴシック W3.ttc", "Hiragino Sans GB.ttc"],
        "ko" => &["AppleSDGothicNeo.ttc"],
        "th" => &["Thonburi.ttc"],
        _ => return None,
    };
    let directories = [
        "/System/Library/Fonts",
        "/System/Library/Fonts/Supplemental",
    ];
    directories
        .into_iter()
        .flat_map(|directory| {
            names
                .iter()
                .map(move |name| PathBuf::from(directory).join(name))
        })
        .find(|path| path.is_file())
        .map(|path| (path, 0))
}
