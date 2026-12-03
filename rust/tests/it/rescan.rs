//! A forced Rust rescan of songs PHP scanned changes what a forced PHP rescan changes (#244). Rust
//! reads the length getID3 does and stores it as PHP's PDO binding does (14 significant digits),
//! so no column ends up different. Like Laravel, it counts a length 4 ε or more away from the
//! stored one as a change: PHP re-saves such songs on every forced rescan, touching `updated_at`,
//! and so does Rust.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use app::testing::SharedDatabase;
use laravel::storage;
use laravel::testing::prelude::*;
use serde_json::Value;

fn legacy_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/rescan/legacy.php")
}

/// Copies every file under `from` into `to`, keeping the folders.
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// The paths of the songs a rescan touched, after checking it changed no other column.
fn touched(before: &Value, after: &Value, by: &str) -> BTreeSet<String> {
    let (before, after) = (before["songs"].as_array().unwrap(), after["songs"].as_array().unwrap());
    assert_eq!(before.len(), after.len(), "{by}'s rescan added or removed songs");

    let mut touched = BTreeSet::new();
    for (before, after) in before.iter().zip(after) {
        let changed: Vec<String> = before
            .as_object()
            .unwrap()
            .iter()
            .filter(|(column, value)| after[column.as_str()] != **value)
            .map(|(column, value)| format!("{column}: {value} -> {}", after[column.as_str()]))
            .collect();
        match changed.as_slice() {
            [] => {}
            [updated_at] if updated_at.starts_with("updated_at:") => {
                touched.insert(before["path"].as_str().unwrap().to_owned());
            }
            _ => panic!("{by}'s rescan changed {}: {}", before["path"], changed.join(", ")),
        }
    }

    touched
}

#[laravel::test]
async fn a_forced_rescan_of_songs_php_scanned_changes_what_php_changes() -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_rescan") else {
        return Ok(());
    };
    // The PHP tests' songs and the scan parity fixtures: MP3s with and without Xing headers,
    // FLAC, Ogg Vorbis and Opus, M4A, WAV, AIFF, APE, Musepack, WavPack and WMA.
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let media = tempfile::tempdir()?;
    copy_tree(&root.join("../tests/songs"), &media.path().join("songs"));
    copy_tree(&root.join("tests/fixtures/audio"), &media.path().join("fixtures"));
    let images = tempfile::tempdir()?;

    let script = legacy_script();
    let media_path = media.path().to_string_lossy().into_owned();
    let image_path = images.path().to_string_lossy().into_owned();
    let php_scan = || shared.php(&script, &["scan", &media_path, &image_path], "");
    let dump = || -> Value { serde_json::from_str(&shared.php(&script, &["dump"], "")).unwrap() };
    // `updated_at` has whole seconds: each rescan starts in a later one.
    let next_second = || std::thread::sleep(Duration::from_millis(1100));

    // The first rescan settles the library PHP's fixture database started with.
    php_scan();
    next_second();
    php_scan();
    let scanned = dump();
    assert!(scanned["songs"].as_array().unwrap().len() >= 40, "PHP scanned the media: {scanned}");

    next_second();
    php_scan();
    let php_rescanned = dump();
    let php_touched = touched(&scanned, &php_rescanned, "PHP");

    next_second();
    let rust = shared.app();
    rust.scope(async || {
        let _disk = storage::fake("images").unwrap();
        rust.command("koel:scan --force").await.assert_successful();
        laravel::Result::<()>::Ok(())
    })
    .await?;
    let rust_rescanned = dump();
    let rust_touched = touched(&php_rescanned, &rust_rescanned, "Rust");

    assert_eq!(rust_touched, php_touched);
    // Songs whose length has more than 14 significant digits, such as the fixtures' MP3s.
    assert!(!php_touched.is_empty());
    assert!(php_touched.len() < scanned["songs"].as_array().unwrap().len());
    assert_eq!(rust_rescanned["audits"], php_rescanned["audits"]);

    Ok(())
}
