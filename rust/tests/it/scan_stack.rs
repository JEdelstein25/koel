//! Request-time scans on a debug build's 2 MB test thread (#245): every file of
//! rust/tests/fixtures/audio and tests/songs, through `scanning::thread::run` as the media path
//! setting and uploads scan, and through `PUT api/settings/media-path`. Before #245 the route
//! overflowed the test thread's stack on the first song.

use std::path::{Path, PathBuf};

use app::enums::{Edition, SongStorageType};
use app::media::scanning::directory_scanner::gather_files;
use app::media::scanning::tags::FileScanner;
use app::media::scanning::{IndividualFileHandler, ScanConfiguration, thread};
use app::models::{Audit, Setting, Song, User};
use app::services::song_service::SongService;
use app::services::token_manager;
use laravel::storage;
use laravel::testing::prelude::*;
use serde_json::json;

/// The audio files of both fixture folders koel accepts: 37 in rust/tests/fixtures/audio and 10
/// in tests/songs. Which of them are readable depends on whether ffprobe is installed (WMA and
/// the other formats lofty can't read need it), so the tests count them with the tag reader.
const FILES: usize = 47;

fn readable(files: &[PathBuf]) -> usize {
    let scanner = FileScanner::from_config();
    files.iter().filter(|file| scanner.scan(file, None).is_ok()).count()
}

/// Both fixture folders, copied into a media folder of the test's own.
fn media() -> laravel::Result<tempfile::TempDir> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let media = tempfile::tempdir()?;
    copy_dir(&root.join("tests/fixtures/audio"), &media.path().join("audio"))?;
    copy_dir(&root.join("../tests/songs"), &media.path().join("songs"))?;

    Ok(media)
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }

    Ok(())
}

fn canonical(path: &Path) -> laravel::Result<String> {
    Ok(std::fs::canonicalize(path)?.to_string_lossy().into_owned())
}

#[laravel::test]
async fn scan_every_fixture_on_the_scan_thread(_app: Application) -> laravel::Result<()> {
    let _images = storage::fake("images")?;
    let media = media()?;
    Setting::set("media_path", canonical(media.path())?, None).await?;
    let owner = User::factory().admin().create().await?;
    let files: Vec<PathBuf> = gather_files(media.path())?;
    assert_eq!(files.len(), FILES);
    let readable = readable(&files);
    assert!(readable >= 42, "only {readable} fixtures are readable");

    // As the media path setting scans: a handler per file, writing the song where it lies.
    let mut scanned = 0;
    for file in &files {
        let path = file.to_string_lossy().into_owned();
        let config = ScanConfiguration::new(owner.id);
        let result = thread::run(move || async move {
            Ok(IndividualFileHandler::new(FileScanner::from_config())
                .handle(&path, &config)
                .await)
        })
        .await?;

        if result.is_success() {
            scanned += 1;
        }
    }
    assert_eq!(scanned, readable);
    assert_eq!(Song::query().count().await?, readable as u64);

    // As uploads scan: the local copy, stored at a cloud location.
    let mut stored = 0;
    for (index, file) in files.into_iter().enumerate() {
        let owner = owner.clone();
        let song = thread::run(move || async move {
            SongService::new()
                .scan_and_store(
                    &file,
                    &format!("s3://bucket/{index}"),
                    "Upload.mp3",
                    &owner,
                    SongStorageType::S3,
                    Edition::Community,
                )
                .await
        })
        .await;

        if song.is_ok() {
            stored += 1;
        }
    }
    assert_eq!(stored, readable);

    Ok(())
}

#[laravel::test]
async fn the_media_path_route_scans_every_fixture(app: Application) -> laravel::Result<()> {
    let _images = storage::fake("images")?;
    let media = media()?;
    let readable = readable(&gather_files(media.path())?);
    let admin = User::factory().admin().create().await?;
    let token = token_manager::create_token(&admin, &["*"]).await?.plain_text_token;

    app.put("/api/settings/media-path")
        .token(token)
        .header("accept", "application/json")
        .json(json!({ "path": canonical(media.path())? }))
        .await
        .assert_status(204);

    assert_eq!(Song::query().count().await?, readable as u64);
    // The scan thread writes as part of the request, so each new song (morph `playable`) is audited.
    let audited = Audit::query()
        .filter(Audit::auditable_type.eq("playable"))
        .filter(Audit::event.eq("created"))
        .count()
        .await?;
    assert_eq!(audited, readable as u64);

    Ok(())
}

#[laravel::test]
async fn a_scan_error_comes_back_to_the_caller(_app: Application) -> laravel::Result<()> {
    let error = thread::run(|| async { Err::<(), _>(laravel::Error::msg("unreadable")) })
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "unreadable");

    Ok(())
}
