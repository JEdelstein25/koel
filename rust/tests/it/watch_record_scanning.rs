//! Watch-record scans (`koel:scan "<record>"`). Ports
//! tests/Integration/Services/Scanners/WatchRecordScannerTest.php; ScanCommandTest.php has no
//! watch-record cases, so the command's are new here.

use std::path::{Path, PathBuf};

use app::events::LibraryChanged;
use app::media::scanning::ScanConfiguration;
use app::media::scanning::directory_scanner;
use app::media::scanning::watch_record::{self, InotifyWatchRecord};
use app::models::{Album, Setting, Song, User};
use app::services::library_summary_service;
use laravel::event;
use laravel::storage;
use laravel::testing::prelude::*;

fn song_file(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tests/songs")
        .join(name)
        .canonicalize()
        .unwrap()
}

fn path_of(name: &str) -> String {
    song_file(name).to_string_lossy().into_owned()
}

/// The PHP test's setUp: the media path is the PHP tests' songs, with images on a fake disk.
async fn set_up() -> laravel::Result<(storage::FakeDisk, ScanConfiguration)> {
    let disk = storage::fake("images").unwrap();
    Setting::set("media_path", path_of(""), None).await?;
    let owner = User::factory().admin().create().await?;

    Ok((disk, ScanConfiguration::new(owner.id)))
}

async fn scan(record: &str, config: &ScanConfiguration) -> laravel::Result<()> {
    watch_record::scan(&InotifyWatchRecord::parse(record)?, config).await
}

async fn has_song_at(path: &str) -> laravel::Result<bool> {
    Ok(Song::query().filter(Song::path.eq(path)).count().await? > 0)
}

#[laravel::test]
async fn parse_inotifywait_records() {
    let file = InotifyWatchRecord::parse("CLOSE_WRITE,CLOSE /media/a song.mp3").unwrap();
    assert_eq!(file.path(), "/media/a song.mp3");
    assert!(file.is_new_or_modified() && !file.is_deleted() && !file.is_directory());

    let moved_away = InotifyWatchRecord::parse("MOVED_FROM,ISDIR /media/dir").unwrap();
    assert!(moved_away.is_deleted() && !moved_away.is_new_or_modified() && moved_away.is_directory());

    for record in ["DELETE /m/x.mp3", "MOVED_FROM /m/x.mp3"] {
        assert!(InotifyWatchRecord::parse(record).unwrap().is_deleted());
    }
    for record in ["CREATE /m/x.mp3", "MOVED_TO /m/x.mp3", "CLOSE_WRITE /m/x.mp3"] {
        assert!(InotifyWatchRecord::parse(record).unwrap().is_new_or_modified());
    }
    // Events match whole names only, and only ISDIR makes a directory.
    let other = InotifyWatchRecord::parse("CLOSE_NOWRITE,ISDIRX /m").unwrap();
    assert!(!other.is_new_or_modified() && !other.is_deleted() && !other.is_directory());

    assert!(InotifyWatchRecord::parse("DELETE").is_err());
}

#[laravel::test]
async fn scan_added_song_via_watch(_app: Application) -> laravel::Result<()> {
    let (_disk, config) = set_up().await?;
    let path = path_of("blank.mp3");

    scan(&format!("CLOSE_WRITE,CLOSE {path}"), &config).await?;

    let song = Song::query().filter(Song::path.eq(path.as_str())).first_or_fail().await?;
    assert_eq!(song.owner_id, Some(config.owner_id));
    // Only the named file is scanned.
    assert_eq!(Song::query().count().await?, 1);

    Ok(())
}

#[laravel::test]
async fn scan_deleted_song_via_watch(_app: Application) -> laravel::Result<()> {
    let (_disk, config) = set_up().await?;
    let song = Song::factory().create().await?;
    let other = Song::factory().create().await?;

    scan(&format!("DELETE {}", song.path), &config).await?;

    assert!(!has_song_at(&song.path).await?);
    assert!(has_song_at(&other.path).await?);

    Ok(())
}

#[laravel::test]
async fn scan_deleted_directory_via_watch(_app: Application) -> laravel::Result<()> {
    let (_disk, config) = set_up().await?;
    directory_scanner::scan(&song_file(""), &config, 1, |_| {}).await?;
    assert!(has_song_at(&path_of("subdir/sic.mp3")).await?);

    scan(&format!("MOVED_FROM,ISDIR {}", path_of("subdir")), &config).await?;

    for name in ["sic.mp3", "no-name.mp3", "back-in-black.ogg", "uppercase-extension.MP3"] {
        assert!(!has_song_at(&path_of(&format!("subdir/{name}"))).await?, "{name}");
    }
    // Songs outside the directory stay.
    assert!(has_song_at(&path_of("full.mp3")).await?);

    Ok(())
}

#[laravel::test]
async fn scan_new_directory_via_watch(_app: Application) -> laravel::Result<()> {
    let (_disk, config) = set_up().await?;

    scan(&format!("MOVED_TO,ISDIR {}", path_of("subdir")), &config).await?;

    let mut paths: Vec<String> = Song::query()
        .get()
        .await?
        .into_iter()
        .map(|song| song.path)
        .collect();
    paths.sort();
    let mut expected: Vec<String> = ["back-in-black.ogg", "no-name.mp3", "sic.mp3", "uppercase-extension.MP3"]
        .map(|name| path_of(&format!("subdir/{name}")))
        .into();
    expected.sort();
    assert_eq!(paths, expected);

    Ok(())
}

#[laravel::test]
async fn a_broken_file_is_logged_not_failed(_app: Application) -> laravel::Result<()> {
    let (_disk, config) = set_up().await?;

    scan(&format!("CLOSE_WRITE,CLOSE {}", path_of("fake.mp3")), &config).await?;

    assert_eq!(Song::query().count().await?, 0);

    Ok(())
}

#[laravel::test]
async fn watched_changes_prune_the_library(_app: Application) -> laravel::Result<()> {
    let (_disk, config) = set_up().await?;
    let events = event::fake().only::<LibraryChanged>();
    let song = Song::factory().create().await?;

    scan(&format!("DELETE {}", song.path), &config).await?;

    events.assert_dispatched::<LibraryChanged>();

    Ok(())
}

#[laravel::test]
async fn library_changed_prunes_empty_albums_and_invalidates_the_summaries(_app: Application) -> laravel::Result<()> {
    let (_disk, config) = set_up().await?;
    let song = Song::factory().create().await?;
    let kept = Song::factory().create().await?;
    let before = library_summary_service::get_library_changed_at().await?;

    scan(&format!("DELETE {}", song.path), &config).await?;

    assert!(Album::find(song.album_id.clone().unwrap()).await?.is_none());
    assert!(Album::find(kept.album_id.clone().unwrap()).await?.is_some());
    assert_ne!(library_summary_service::get_library_changed_at().await?, before);

    Ok(())
}

#[laravel::test]
async fn the_command_applies_a_watch_record(app: Application) -> laravel::Result<()> {
    let (_disk, _config) = set_up().await?;
    let path = path_of("blank.mp3");

    app.command_args(["koel:scan", &format!("CLOSE_WRITE,CLOSE {path}")])
        .await
        .assert_successful();
    assert!(has_song_at(&path).await?);
    assert_eq!(Song::query().count().await?, 1);

    app.command_args(["koel:scan", &format!("DELETE {path}")])
        .await
        .assert_successful();
    assert_eq!(Song::query().count().await?, 0);

    Ok(())
}
