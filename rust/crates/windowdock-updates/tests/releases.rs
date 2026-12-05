use std::io::{Cursor, Write};

use serde_json::json;
use sha2::{Digest, Sha256};
use tempfile::tempdir;
use windowdock_updates::{
    MAX_ARCHIVE_BYTES, ReleaseOffer, UpdateNotes, Version, parse_checksum, stage_verified,
    valid_windows_name, verify_archive, write_verified_archive,
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

fn digest(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
fn stable_offers_require_a_new_canonical_version_and_exact_asset_pair() {
    let package = "WindowDock-0.4.0-rust-win-x64.zip";
    let hash = "ab".repeat(32);
    let mut payload = json!({
        "tag_name": "v0.4.0", "draft": false, "prerelease": false,
        "body": "🧪".repeat(17000),
        "assets": [
            {"name": package, "size": 47, "digest": format!("sha256:{hash}"), "browser_download_url": "https://example.invalid/do-not-use"},
            {"name": format!("{package}.sha256"), "size": 300},
        ],
    });
    let parse = |value: &serde_json::Value, current| {
        ReleaseOffer::parse(&serde_json::to_vec(value).unwrap(), current).unwrap()
    };
    let offer = parse(&payload, "0.3.0").unwrap();
    assert_eq!(offer.notes.version, "0.4.0");
    assert_eq!(offer.notes.notes.encode_utf16().count(), 32000);
    assert_eq!(offer.published_digest, Some(hash));
    assert_eq!(
        offer.release_url(),
        "https://github.com/poikilometis/WindowDock/releases/tag/v0.4.0"
    );
    assert_eq!(offer.package_name(), package);
    assert!(parse(&payload, "0.4.0").is_none());
    assert!(parse(&payload, "0.4.0-rc.2").is_some());
    assert!(parse(&payload, "0.4.0-nightly.1").is_none());
    assert!(parse(&payload, "0.4.0-rc.02").is_none());

    let mut legacy = payload.clone();
    legacy["assets"][0]["name"] = json!("WindowDock-0.4.0-win-x64.zip");
    legacy["assets"][1]["name"] = json!("WindowDock-0.4.0-win-x64.zip.sha256");
    assert!(parse(&legacy, "0.3.0").is_none());

    let mut invalid_digest = payload.clone();
    invalid_digest["assets"][0]["digest"] = json!("sha256:incomplete");
    assert!(ReleaseOffer::parse(&serde_json::to_vec(&invalid_digest).unwrap(), "0.3.0").is_err());
    invalid_digest["assets"][0]["digest"] = serde_json::Value::Null;
    assert!(
        parse(&invalid_digest, "0.3.0")
            .unwrap()
            .published_digest
            .is_none()
    );
    payload["assets"][1]["size"] = json!(4097);
    assert!(parse(&payload, "0.3.0").is_none());
    payload["assets"][1]["size"] = json!(300);

    payload["assets"][0]["size"] = json!(MAX_ARCHIVE_BYTES + 1);
    assert!(parse(&payload, "0.3.0").is_none());
    payload["assets"][0]["size"] = json!(50);
    payload["prerelease"] = json!(true);
    assert!(parse(&payload, "0.3.0").is_none());
    payload["prerelease"] = json!(false);
    payload["tag_name"] = json!("v0.04.0");
    assert!(parse(&payload, "0.3.0").is_none());
    payload["tag_name"] = json!("v0.4.0");
    let duplicate = payload["assets"][0].clone();
    payload["assets"].as_array_mut().unwrap().push(duplicate);
    assert!(parse(&payload, "0.3.0").is_none());
    for rejected in [
        "0.3",
        "0.3.0.0",
        "+0.3.0",
        "0.03.0",
        "0.3.0-rc.1",
        "3.2147483648.0",
    ] {
        assert!(Version::parse(rejected).is_none());
    }
}

#[test]
fn checksum_and_download_match_exact_filename_length_and_metadata_digest() {
    let bytes = b"fixture package";
    let actual = digest(bytes);
    let target = tempdir().unwrap();
    let file = target.path().join("release.zip");
    let offer = ReleaseOffer {
        notes: UpdateNotes {
            version: "0.4.0".into(),
            notes: String::new(),
        },
        package_length: bytes.len() as u64,
        published_digest: Some(actual.clone()),
    };
    let package = offer.package_name();
    let sidecar = format!("{}  {package}\n", actual.to_ascii_uppercase());
    let parsed = parse_checksum(sidecar.as_bytes(), &package).unwrap();
    assert_eq!(parsed, actual);
    assert!(parse_checksum(format!("{actual}  wrong.zip").as_bytes(), &package).is_err());
    assert!(parse_checksum(format!("{sidecar}{sidecar}").as_bytes(), &package).is_err());
    assert!(parse_checksum(&vec![0; 4097], &package).is_err());
    assert!(write_verified_archive(&b"a"[..], &file, &offer, &parsed).is_err());
    assert!(!file.exists());
    assert!(
        write_verified_archive(
            &b"longer than expected sealed file"[..],
            &file,
            &offer,
            &parsed
        )
        .is_err()
    );
    assert!(!file.exists());
    assert!(write_verified_archive(&bytes[..], &file, &offer, &"00".repeat(32)).is_err());
    assert!(!file.exists());
    assert_eq!(
        write_verified_archive(&bytes[..], &file, &offer, &parsed).unwrap(),
        actual
    );
    assert!(write_verified_archive(&bytes[..], &file, &offer, &parsed).is_err());
    assert_eq!(
        verify_archive(std::fs::File::open(&file).unwrap(), &parsed).unwrap(),
        bytes.len() as u64
    );
}

fn zip_fixture(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, data) in files {
        zip.start_file(*name, options).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn staged_zip_keeps_runtime_paths_and_rejects_nonempty_targets() {
    let scratch = tempdir().unwrap();
    let asset = scratch.path().join("release.zip");
    let bytes = zip_fixture(&[
        ("WindowDock.exe", b"fixture"),
        (".runtime/pkg/dotnet.dll", b"runtime"),
        ("ja/資料.txt", "資料".as_bytes()),
    ]);
    std::fs::write(&asset, &bytes).unwrap();
    let path = scratch.path().join("staging");
    assert!(stage_verified(&asset, &path, &"00".repeat(32)).is_err());
    assert!(!path.exists());
    let staged = stage_verified(&asset, &path, &digest(&bytes)).unwrap();
    assert_eq!(staged.files().len(), 3);
    assert_eq!(
        std::fs::read(path.join(".runtime/pkg/dotnet.dll")).unwrap(),
        b"runtime"
    );
    assert_eq!(
        std::fs::read_to_string(path.join("ja/資料.txt")).unwrap(),
        "資料"
    );
    assert!(stage_verified(&asset, &path, &digest(&bytes)).is_err());
}

#[test]
fn zip_validation_rejects_paths_devices_conflicts_and_symlinks_before_writing() {
    let scratch = tempdir().unwrap();
    let asset = scratch.path().join("release.zip");
    let stage = scratch.path().join("staging");
    let file = b"fixture".as_slice();
    for rejected in [
        vec![("../entry.txt", file)],
        vec![("DATA/preferences.json", file)],
        vec![("data-rust/preferences.json", file)],
        vec![("notes.txt:stream", file)],
        vec![("NUL.txt", file)],
        vec![("nested/LPT¹ .txt", file)],
        vec![("nested/a. ", file)],
        vec![("file", file), ("file/child", file)],
        vec![("same.txt", file), ("SAME.txt", file)],
        vec![("one/x", file), ("ONE/y", file)],
        vec![(".windowdock-update.lock", file)],
    ] {
        let bytes = zip_fixture(&rejected);
        std::fs::write(&asset, &bytes).unwrap();
        assert!(
            stage_verified(&asset, &stage, &digest(&bytes)).is_err(),
            "{rejected:?}"
        );
        assert!(!stage.exists());
    }
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.add_symlink("shortcut", "outside", SimpleFileOptions::default())
        .unwrap();
    let bytes = zip.finish().unwrap().into_inner();
    std::fs::write(&asset, &bytes).unwrap();
    assert!(stage_verified(&asset, &stage, &digest(&bytes)).is_err());
    assert!(!stage.exists());
    assert!(valid_windows_name(".runtime"));
    assert!(!valid_windows_name("CONOUT$.tmp"));
}
