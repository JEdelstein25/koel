//! Writing scanned files into the library. Ports tests/Integration/Services/Scanners/
//! IndividualFileHandlerTest.php, the createOrUpdateSongFromScan cases of
//! tests/Integration/Services/SongServiceTest.php, the cover cases of
//! tests/Integration/Services/AlbumServiceTest.php, tests/Integration/Observers/AlbumObserverTest.php,
//! the folder cases of tests/Integration/Services/MediaBrowserTest.php,
//! tests/Unit/Jobs/GenerateAlbumSmallCoverJobTest.php and
//! tests/Unit/Services/Scanners/ScannerCacheStrategyTest.php, plus `koel:scan` on the PHP tests'
//! songs. The directory scan ports tests/Integration/Services/Scanners/DirectoryScannerTest.php and
//! ScannedFileServiceTest.php, tests/Feature/Commands/ScanCommandTest.php (with
//! ScanChunkCommandTest's owner and visibility through --jobs), and
//! tests/Integration/Listeners/DeleteNonExistingRecordsPostSyncTest.php,
//! tests/Unit/Listeners/WriteSyncLogTest.php and tests/Integration/Events/MediaScanCompletedTest.php.
//! ScanIndexerTest and the search-index cases don't apply: Rust's search engine reads the tables,
//! so there's no index to update. The side-by-side check against PHP is scripts/parity/scan/run.py.

use std::path::{Path, PathBuf};

use app::enums::{ScanResultType, SongStorageType};
use app::jobs::{GenerateAlbumSmallCover, GenerateAlbumThumbnail};
use app::media::scanning::cache::ScannerCache;
use app::media::scanning::completion::{self, MediaScanCompleted};
use app::media::scanning::directory_scanner::{self, ScanProgress};
use app::media::scanning::recorder;
use app::media::scanning::tags::{FileScanner, ScanInformation};
use app::media::scanning::{IndividualFileHandler, ScanConfiguration, ScanResult, ScanSummary};
use app::models::{Album, Artist, DuplicateUpload, Folder, Setting, Song, User};
use app::services::media_browser::MediaBrowser;
use app::services::song_service::SongService;
use app::services::{album_service, library_manager, library_summary_service};
use laravel::event;
use laravel::model::{create, update};
use laravel::queue;
use laravel::storage;
use laravel::testing::prelude::*;

fn song_file(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tests/songs")
        .join(name)
        .canonicalize()
        .unwrap()
}

/// PHP's tests/fixtures/cover.png: a 512×512 PNG.
fn cover_png() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/cover.png")
}

fn scan(name: &str) -> ScanInformation {
    FileScanner::default().scan(song_file(name), None).unwrap()
}

/// The PHP tests' setUp: a media path of their own (a temporary folder), and images on a fake
/// disk.
fn media_path() -> (tempfile::TempDir, storage::FakeDisk) {
    let media = tempfile::tempdir().unwrap();
    let disk = storage::fake("images").unwrap();

    (media, disk)
}

async fn set_media_path(media: &Path) -> laravel::Result<()> {
    Setting::set("media_path", media.to_string_lossy(), None).await
}

async fn admin() -> laravel::Result<User> {
    User::factory().admin().create().await
}

async fn create_from_scan(info: &ScanInformation, config: &ScanConfiguration) -> laravel::Result<Song> {
    SongService::new().create_or_update_song_from_scan(info, config).await
}

async fn artist_of(song: &Song) -> laravel::Result<Artist> {
    Artist::find_or_fail(song.artist_id.clone().unwrap()).await
}

async fn album_of(song: &Song) -> laravel::Result<Album> {
    Album::find_or_fail(song.album_id.clone().unwrap()).await
}

// IndividualFileHandlerTest

#[laravel::test]
async fn skip_an_upload_that_awaits_a_duplicate_decision(_app: Application) -> laravel::Result<()> {
    let temp = tempfile::tempdir()?;
    let uploads = temp.path().join("__KOEL_UPLOADS_$1__");
    std::fs::create_dir_all(&uploads)?;
    let path = uploads.join("full.mp3");
    std::fs::copy(song_file("full.mp3"), &path)?;
    let path = path.to_string_lossy().into_owned();
    create!(DuplicateUpload::factory() { location: path.clone() }).await?;
    let owner = admin().await?;

    let result = IndividualFileHandler::new(FileScanner::default())
        .handle(&path, &ScanConfiguration::new(owner.id))
        .await;

    assert_eq!(result.kind, ScanResultType::Skipped);
    assert_eq!(Song::query().filter(Song::path.eq(path.as_str())).count().await?, 0);

    Ok(())
}

#[laravel::test]
async fn skip_an_unchanged_file_unless_forced(_app: Application) -> laravel::Result<()> {
    let (media, _disk) = media_path();
    set_media_path(media.path()).await?;
    let owner = admin().await?;
    let path = song_file("full.mp3").to_string_lossy().into_owned();
    let mut handler = IndividualFileHandler::new(FileScanner::default());

    let first = handler.handle(&path, &ScanConfiguration::new(owner.id)).await;
    let second = handler.handle(&path, &ScanConfiguration::new(owner.id)).await;
    let forced = ScanConfiguration {
        force: true,
        ..ScanConfiguration::new(owner.id)
    };
    let third = handler.handle(&path, &forced).await;
    let broken = handler.handle(&song_file("fake.mp3").to_string_lossy(), &forced).await;

    assert_eq!(
        (first.kind, second.kind, third.kind, broken.kind),
        (
            ScanResultType::Success,
            ScanResultType::Skipped,
            ScanResultType::Success,
            ScanResultType::Error
        )
    );
    assert!(broken.error.is_some_and(|error| !error.is_empty()));

    Ok(())
}

// SongServiceTest

#[laravel::test]
async fn rescan_does_not_extract_folder_structure_for_song_already_in_folder(_app: Application) -> laravel::Result<()> {
    let (media, _disk) = media_path();
    // Under the media path, so a song not yet in a folder would get one.
    std::fs::create_dir_all(media.path().join("deeper"))?;
    let path = media.path().join("deeper/full.mp3");
    std::fs::copy(song_file("full.mp3"), &path)?;
    set_media_path(media.path()).await?;
    let info = FileScanner::default().scan(&path, None).unwrap();
    let folder = Folder::factory().create().await?;
    let song = create!(Song::factory() {
        folder: &folder,
        path: info.path.clone(),
    })
    .await?;
    let config = ScanConfiguration {
        force: true,
        ..ScanConfiguration::new(song.owner_id.unwrap())
    };

    let song = create_from_scan(&info, &config).await?;

    assert_eq!(song.folder_id, Some(folder.id));
    assert_eq!(Folder::query().count().await?, 1);

    Ok(())
}

#[laravel::test]
async fn create_from_scan_stores_music_brainz_ids(_app: Application) -> laravel::Result<()> {
    let (media, _disk) = media_path();
    set_media_path(media.path()).await?;
    let owner = admin().await?;

    let song = create_from_scan(&scan("full-vorbis-comments.flac"), &ScanConfiguration::new(owner.id)).await?;

    assert_eq!(song.mbid.as_deref(), Some("11111111-1111-1111-1111-111111111111"));
    assert_eq!(
        album_of(&song).await?.mbid.as_deref(),
        Some("22222222-2222-2222-2222-222222222222")
    );
    assert_eq!(
        artist_of(&song).await?.mbid.as_deref(),
        Some("33333333-3333-3333-3333-333333333333")
    );

    Ok(())
}

#[laravel::test]
async fn create_from_scan_keeps_existing_album_and_artist_music_brainz_ids(_app: Application) -> laravel::Result<()> {
    let (media, _disk) = media_path();
    set_media_path(media.path()).await?;
    let owner = admin().await?;
    let edition = app::enums::Edition::Community;
    let mut artist = Artist::get_or_create(owner.id, "Koel", edition).await?;
    update!(artist {
        mbid: Some("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa".to_owned())
    })
    .await?;
    let mut album = Album::get_or_create(&artist, "Koel Testing Vol. 1").await?;
    update!(album {
        mbid: Some("bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb".to_owned())
    })
    .await?;

    let song = create_from_scan(&scan("full-vorbis-comments.flac"), &ScanConfiguration::new(owner.id)).await?;

    assert_eq!(
        artist_of(&song).await?.mbid.as_deref(),
        Some("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa")
    );
    assert_eq!(
        album_of(&song).await?.mbid.as_deref(),
        Some("bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb")
    );
    assert_eq!(song.mbid.as_deref(), Some("11111111-1111-1111-1111-111111111111"));

    Ok(())
}

#[laravel::test]
async fn create_from_scan_does_not_stamp_the_album_artist_id_on_the_song_artist(
    _app: Application,
) -> laravel::Result<()> {
    let (media, _disk) = media_path();
    set_media_path(media.path()).await?;
    let owner = admin().await?;

    // The file credits the same name as both artist and album artist, so both resolve to one row.
    // Its artist identifier must win over the album artist's.
    let song = create_from_scan(&scan("full-vorbis-comments.flac"), &ScanConfiguration::new(owner.id)).await?;

    let album = album_of(&song).await?;
    assert_eq!(album.artist_id, song.artist_id);
    assert_eq!(
        artist_of(&song).await?.mbid.as_deref(),
        Some("33333333-3333-3333-3333-333333333333")
    );

    Ok(())
}

#[laravel::test]
async fn create_from_scan_leaves_music_brainz_ids_empty_for_untagged_file(_app: Application) -> laravel::Result<()> {
    let (media, _disk) = media_path();
    set_media_path(media.path()).await?;
    let owner = admin().await?;

    let song = create_from_scan(&scan("full.mp3"), &ScanConfiguration::new(owner.id)).await?;

    assert_eq!(song.mbid, None);
    assert_eq!(album_of(&song).await?.mbid, None);
    assert_eq!(artist_of(&song).await?.mbid, None);

    Ok(())
}

#[laravel::test]
async fn create_from_scan_stores_the_length_as_php_does(_app: Application) -> laravel::Result<()> {
    // PDO binds getID3's 0.037145833333333336 as PHP's (string), 14 significant digits.
    let random = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio/broken/random-bytes.mp3");
    let info = FileScanner::default().scan(&random, None).unwrap();
    let (media, _disk) = media_path();
    set_media_path(media.path()).await?;
    let config = ScanConfiguration::new(admin().await?.id);

    let song = create_from_scan(&info, &config).await?;

    assert_eq!(Song::find_or_fail(song.id).await?.length, 0.037_145_833_333_333);

    Ok(())
}

#[laravel::test]
async fn create_or_update_from_scan(_app: Application) -> laravel::Result<()> {
    let (media, disk) = media_path();
    set_media_path(media.path()).await?;
    let owner = admin().await?;

    let song = create_from_scan(&scan("full.mp3"), &ScanConfiguration::new(owner.id)).await?;

    assert_eq!(song.title(), "Amet");
    assert_eq!(song.track, Some(5));
    assert_eq!(song.disc, 3);
    assert_eq!(song.lyrics(), "Foo\rbar");
    assert_eq!(song.mtime, app::helpers::get_mtime(song_file("full.mp3")));
    assert_eq!(song.year, Some(2015));
    assert!(!song.is_public);
    assert_eq!(song.owner_id, Some(owner.id));
    assert_eq!(song.artist_name.as_deref(), Some("Koel"));
    assert_eq!(song.album_name.as_deref(), Some("Koel Testing Vol. 1"));
    assert_eq!(song.file_size, Some(72_081));

    let album = album_of(&song).await?;
    assert_eq!(album.year, Some(2015));
    // The embedded picture is the album's cover, with its thumbnail and small cover.
    let cover = album.cover.clone().expect("the album has a cover");
    disk.assert_exists(&cover).await;
    disk.assert_exists(&album.thumbnail().unwrap()).await;
    disk.assert_exists(album.small_cover.as_deref().expect("the album has a small cover"))
        .await;

    Ok(())
}

#[laravel::test]
async fn create_from_scan_numbers_vinyl_tracks_in_label_order(_app: Application) -> laravel::Result<()> {
    let (media, _disk) = media_path();
    set_media_path(media.path()).await?;
    let owner = admin().await?;
    let mut info = scan("full.mp3");
    let mut service = SongService::new();

    let mut songs = Vec::new();
    for label in ["B1", "A10", "A2"] {
        info.path = format!("/vinyl/{label}.mp3");
        info.track_label = Some(label.to_owned());
        info.track = 99;
        let song = service
            .create_or_update_song_from_scan(&info, &ScanConfiguration::new(owner.id))
            .await?;
        songs.push((label, song.id));
    }

    for (label, expected) in [("A2", 1), ("A10", 2), ("B1", 3)] {
        let id = songs.iter().find(|(l, _)| *l == label).unwrap().1.clone();
        assert_eq!(Song::find_or_fail(id).await?.track, Some(expected), "{label}");
    }

    Ok(())
}

#[laravel::test]
async fn rescan_ignoring_track_keeps_the_current_track_label(_app: Application) -> laravel::Result<()> {
    let (media, _disk) = media_path();
    set_media_path(media.path()).await?;
    let owner = admin().await?;
    let mut info = scan("full.mp3");
    let mut song = create_from_scan(&info, &ScanConfiguration::new(owner.id)).await?;
    update!(song {
        track_label: Some("A1".to_owned())
    })
    .await?;

    info.track_label = Some("B2".to_owned());
    let config = ScanConfiguration {
        ignores: vec!["track".to_owned()],
        force: true,
        ..ScanConfiguration::new(owner.id)
    };
    create_from_scan(&info, &config).await?;

    assert_eq!(Song::find_or_fail(song.id).await?.track_label.as_deref(), Some("A1"));

    Ok(())
}

#[laravel::test]
async fn create_from_scan_uses_the_title_sort_tag(_app: Application) -> laravel::Result<()> {
    let (media, _disk) = media_path();
    set_media_path(media.path()).await?;
    let owner = admin().await?;
    let mut info = scan("full.mp3");
    info.title = "The Song".to_owned();
    info.title_sort = Some("Tagged Sort Title".to_owned());

    let song = create_from_scan(&info, &ScanConfiguration::new(owner.id)).await?;

    assert_eq!(song.title_sort, "Tagged Sort Title");

    Ok(())
}

#[laravel::test]
async fn create_from_scan_moves_the_leading_article_without_a_title_sort_tag(_app: Application) -> laravel::Result<()> {
    let (media, _disk) = media_path();
    set_media_path(media.path()).await?;
    let owner = admin().await?;
    let mut info = scan("full.mp3");
    info.title = "The Song".to_owned();
    info.title_sort = None;

    let song = create_from_scan(&info, &ScanConfiguration::new(owner.id)).await?;

    assert_eq!(song.title_sort, "Song, The");

    Ok(())
}

#[laravel::test]
async fn rescan_only_the_title_sort_uses_the_edited_title(_app: Application) -> laravel::Result<()> {
    let (media, _disk) = media_path();
    set_media_path(media.path()).await?;
    let owner = admin().await?;
    let mut info = scan("full.mp3");
    info.title = "The Song".to_owned();
    info.title_sort = Some("Tagged Sort Title".to_owned());
    let mut song = create_from_scan(&info, &ScanConfiguration::new(owner.id)).await?;
    update!(song {
        raw_title: "An Edited Song"
    })
    .await?;

    info.title_sort = None;
    let config = ScanConfiguration {
        ignores: ScanConfiguration::resolve_ignored_tags(&[] as &[&str], &["title_sort"]).unwrap(),
        force: true,
        ..ScanConfiguration::new(owner.id)
    };
    create_from_scan(&info, &config).await?;

    let song = Song::find_or_fail(song.id).await?;
    assert_eq!(song.title(), "An Edited Song");
    assert_eq!(song.title_sort, "Edited Song, An");

    Ok(())
}

#[laravel::test]
async fn rescan_ignoring_track_keeps_the_current_track_number_of_a_vinyl_track(
    _app: Application,
) -> laravel::Result<()> {
    let (media, _disk) = media_path();
    set_media_path(media.path()).await?;
    let owner = admin().await?;
    let mut info = scan("full.mp3");
    info.track_label = Some("A2".to_owned());
    let mut song = create_from_scan(&info, &ScanConfiguration::new(owner.id)).await?;
    update!(song { track: Some(5) }).await?;

    let config = ScanConfiguration {
        ignores: vec!["track".to_owned()],
        force: true,
        ..ScanConfiguration::new(owner.id)
    };
    create_from_scan(&info, &config).await?;

    assert_eq!(Song::find_or_fail(song.id).await?.track, Some(5));

    Ok(())
}

#[laravel::test]
async fn creating_or_updating_from_scan_sets_album_release_year_if_applicable(
    _app: Application,
) -> laravel::Result<()> {
    let (media, _disk) = media_path();
    set_media_path(media.path()).await?;
    let owner = admin().await?;
    let artist = create!(Artist::factory() { user_id: owner.id, raw_name: "Koel" }).await?;
    let album = create!(Album::factory() {
        user_id: owner.id,
        artist: &artist,
        raw_name: "Koel Testing Vol. 1",
        year: None::<i32>,
    })
    .await?;

    let song = create_from_scan(&scan("full.mp3"), &ScanConfiguration::new(owner.id)).await?;

    assert_eq!(song.album_id.as_ref(), Some(&album.id));
    assert_eq!(Album::find_or_fail(album.id).await?.year, Some(2015));

    Ok(())
}

#[laravel::test]
async fn creating_or_updating_from_scan_keeps_the_album_release_year_if_it_already_exists(
    _app: Application,
) -> laravel::Result<()> {
    let (media, _disk) = media_path();
    set_media_path(media.path()).await?;
    let owner = admin().await?;
    let artist = create!(Artist::factory() { user_id: owner.id, raw_name: "Koel" }).await?;
    let album = create!(Album::factory() {
        user_id: owner.id,
        artist: &artist,
        raw_name: "Koel Testing Vol. 1",
        year: 2018,
    })
    .await?;

    let song = create_from_scan(&scan("full.mp3"), &ScanConfiguration::new(owner.id)).await?;

    assert_eq!(song.album_id.as_ref(), Some(&album.id));
    assert_eq!(Album::find_or_fail(album.id).await?.year, Some(2018));

    Ok(())
}

#[laravel::test]
async fn scan_continues_when_cover_art_extraction_fails(_app: Application) -> laravel::Result<()> {
    let (media, _disk) = media_path();
    set_media_path(media.path()).await?;
    let owner = admin().await?;
    let mut info = scan("full.mp3");
    // An embedded picture the decoder can't read, where PHP's test mocks a DecoderException.
    info.cover.as_mut().expect("full.mp3 has a cover").data = b"not an image".to_vec();

    let song = create_from_scan(&info, &ScanConfiguration::new(owner.id)).await?;

    assert_eq!(song.title(), "Amet");
    // No cover: NULL on SQLite, the column's '' default elsewhere.
    assert_eq!(album_of(&song).await?.cover.unwrap_or_default(), "");

    Ok(())
}

#[laravel::test]
async fn create_from_scan_puts_the_song_in_its_folders(_app: Application) -> laravel::Result<()> {
    let (media, _disk) = media_path();
    std::fs::create_dir_all(media.path().join("Artist/Album"))?;
    let path = media.path().join("Artist/Album/full.mp3");
    std::fs::copy(song_file("full.mp3"), &path)?;
    set_media_path(&media.path().canonicalize()?).await?;
    let owner = admin().await?;
    let info = FileScanner::default().scan(&path, None).unwrap();

    let song = create_from_scan(&info, &ScanConfiguration::new(owner.id)).await?;

    let folder = Folder::find_or_fail(song.folder_id.clone().expect("the song is in a folder")).await?;
    assert_eq!(folder.path, "Artist/Album");
    let parent = Folder::find_or_fail(folder.parent_id.clone().unwrap()).await?;
    assert_eq!((parent.path.as_str(), parent.parent_id), ("Artist", None));
    // PHP's save writes the storage cast's '' for local storage.
    let storage: Option<String> = laravel::db::query!("SELECT storage FROM songs WHERE id = {song.id}")
        .scalar()
        .await?;
    assert_eq!(storage.as_deref(), Some(""));

    Ok(())
}

// ScansAndStoresSong

#[laravel::test]
async fn scan_and_store_points_the_song_at_its_storage_location(_app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("images").unwrap();
    let owner = admin().await?;

    let song = SongService::new()
        .scan_and_store(
            &song_file("full.mp3"),
            "s3://bucket/full.mp3",
            "Original Name.mp3",
            &owner,
            SongStorageType::S3,
            app::enums::Edition::Community,
        )
        .await?;

    let song = Song::find_or_fail(song.id).await?;
    assert_eq!(
        (song.path.as_str(), song.storage, song.folder_id),
        ("s3://bucket/full.mp3", SongStorageType::S3, None)
    );
    assert_eq!(song.owner_id, Some(owner.id));
    assert!(
        !song.is_public,
        "uploads are private unless the owner makes them public"
    );

    Ok(())
}

// AlbumServiceTest

fn folder_with_cover(name: &str) -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    std::fs::copy(cover_png(), directory.path().join(name)).unwrap();

    directory
}

#[laravel::test]
async fn give_every_album_in_a_folder_the_folder_cover(_app: Application) -> laravel::Result<()> {
    let disk = storage::fake("images").unwrap();
    let directory = folder_with_cover("cover.png");
    let mut first = Album::factory().create().await?;
    let mut second = Album::factory().create().await?;

    album_service::try_set_album_cover_from_directory(&mut first, directory.path()).await?;
    album_service::try_set_album_cover_from_directory(&mut second, directory.path()).await?;

    for album in [first, second] {
        let cover = Album::find_or_fail(album.id).await?.cover.unwrap();
        assert!(cover.ends_with(".avif"), "{cover}");
        disk.assert_exists(&cover).await;
    }

    Ok(())
}

#[laravel::test]
async fn find_the_folder_cover_again_after_it_is_renamed(_app: Application) -> laravel::Result<()> {
    let disk = storage::fake("images").unwrap();
    let directory = folder_with_cover("cover.png");
    let mut first = Album::factory().create().await?;
    let mut second = Album::factory().create().await?;

    album_service::try_set_album_cover_from_directory(&mut first, directory.path()).await?;
    std::fs::rename(directory.path().join("cover.png"), directory.path().join("folder.png"))?;
    album_service::try_set_album_cover_from_directory(&mut second, directory.path()).await?;

    let cover = Album::find_or_fail(second.id).await?.cover.unwrap();
    disk.assert_exists(&cover).await;

    Ok(())
}

#[laravel::test]
async fn leave_the_album_alone_when_its_folder_has_no_cover(_app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("images").unwrap();
    let directory = folder_with_cover("back.png");
    let mut album = create!(Album::factory() { cover: "" }).await?;

    album_service::try_set_album_cover_from_directory(&mut album, directory.path()).await?;

    assert_eq!(Album::find_or_fail(album.id).await?.cover.as_deref(), Some(""));

    Ok(())
}

#[laravel::test]
async fn store_album_cover(_app: Application) -> laravel::Result<()> {
    let disk = storage::fake("images").unwrap();
    let mut album = Album::factory().create().await?;

    let file_name = album_service::store_album_cover(&mut album, cover_png().to_string_lossy().as_bytes()).await?;

    assert_eq!(Album::find_or_fail(album.id).await?.cover, Some(file_name.clone()));
    disk.assert_exists(&file_name).await;

    Ok(())
}

#[laravel::test]
async fn generate_album_small_cover(_app: Application) -> laravel::Result<()> {
    let disk = storage::fake("images").unwrap();
    disk.put("cover.png", std::fs::read(cover_png())?).await?;
    let mut album = create!(Album::factory() {
        cover: "cover.png",
        small_cover: None::<String>,
    })
    .await?;

    album_service::generate_album_small_cover(&mut album).await?;

    let small_cover = Album::find_or_fail(album.id).await?.small_cover.unwrap();
    let image = image::load_from_memory(&disk.get(&small_cover).await?).unwrap();
    assert_eq!((image.width(), image.height()), (144, 144));

    Ok(())
}

#[laravel::test]
async fn generate_album_thumbnail(_app: Application) -> laravel::Result<()> {
    let disk = storage::fake("images").unwrap();
    disk.put("cover.png", std::fs::read(cover_png())?).await?;
    let album = create!(Album::factory() { cover: "cover.png" }).await?;

    let thumbnail = album_service::generate_album_thumbnail(&album).await?;

    assert_eq!(thumbnail, "cover_thumb.png");
    let image = image::load_from_memory(&disk.get(&thumbnail).await?).unwrap();
    assert_eq!(image.width(), 48);

    Ok(())
}

// GenerateAlbumSmallCoverJobTest

#[laravel::test]
async fn the_small_cover_job_generates_the_small_cover(_app: Application) -> laravel::Result<()> {
    let disk = storage::fake("images").unwrap();
    disk.put("cover.png", std::fs::read(cover_png())?).await?;
    let queue = queue::fake();
    let album = create!(Album::factory() {
        cover: "cover.png",
        small_cover: None::<String>,
    })
    .await?;
    drop(queue);

    GenerateAlbumSmallCover { album: album.clone() }.dispatch_sync().await?;

    assert!(Album::find_or_fail(album.id).await?.small_cover.is_some());

    Ok(())
}

// AlbumObserverTest

#[laravel::test]
async fn dispatch_job_to_generate_thumbnail_upon_creation(_app: Application) -> laravel::Result<()> {
    let queue = queue::fake();

    Album::factory().create().await?;

    queue.assert_pushed_times::<GenerateAlbumThumbnail>(1);

    Ok(())
}

#[laravel::test]
async fn dispatch_job_to_generate_thumbnail_upon_update(_app: Application) -> laravel::Result<()> {
    let mut album = Album::factory().create().await?;
    let queue = queue::fake();

    update!(album {
        cover: Some("new-cover.webp".to_owned())
    })
    .await?;

    queue.assert_pushed_times::<GenerateAlbumThumbnail>(1);

    Ok(())
}

#[laravel::test]
async fn do_not_dispatch_jobs_if_cover_is_empty(_app: Application) -> laravel::Result<()> {
    let queue = queue::fake();

    let mut album = create!(Album::factory() { cover: "" }).await?;
    update!(album { year: Some(1999) }).await?;
    create!(Album::factory() { cover: "" }).await?;

    queue.assert_nothing_pushed();

    Ok(())
}

#[laravel::test]
async fn dispatch_job_to_generate_small_cover_when_missing(_app: Application) -> laravel::Result<()> {
    let queue = queue::fake();

    create!(Album::factory() { small_cover: None::<String> }).await?;

    queue.assert_pushed_times::<GenerateAlbumSmallCover>(1);

    Ok(())
}

#[laravel::test]
async fn do_not_dispatch_job_to_generate_small_cover_when_present(_app: Application) -> laravel::Result<()> {
    let queue = queue::fake();

    create!(Album::factory() { small_cover: "small.webp" }).await?;

    queue.assert_not_pushed::<GenerateAlbumSmallCover>();

    Ok(())
}

// MediaBrowserTest

#[laravel::test]
async fn create_folder_structure_for_song(_app: Application) -> laravel::Result<()> {
    let media = tempfile::tempdir()?;
    let media_path = media.path().to_string_lossy().into_owned();
    set_media_path(media.path()).await?;
    let mut browser = MediaBrowser::default();
    let local = |path: String| async move {
        create!(Song::factory() {
            path: path,
            storage: SongStorageType::Local,
        })
        .await
    };

    let mut song = local(format!("{media_path}/foo/bar/baz.mp3")).await?;
    assert_eq!(song.folder_id, None);
    browser.maybe_create_folder_structure_for_song(&mut song).await?;

    let foo = Folder::query().filter(Folder::path.eq("foo")).first().await?.unwrap();
    let bar = Folder::query()
        .filter(Folder::path.eq("foo/bar") & Folder::parent_id.eq(foo.id.clone()))
        .first()
        .await?
        .unwrap();
    assert_eq!(Song::find_or_fail(song.id).await?.folder_id, Some(bar.id.clone()));

    // Later runs find the folders.
    let mut qux = local(format!("{media_path}/foo/bar/qux.mp3")).await?;
    browser.maybe_create_folder_structure_for_song(&mut qux).await?;
    assert_eq!(Song::find_or_fail(qux.id).await?.folder_id, Some(bar.id));

    let mut in_root = local(format!("{media_path}/baz.mp3")).await?;
    browser.maybe_create_folder_structure_for_song(&mut in_root).await?;
    assert_eq!(Song::find_or_fail(in_root.id).await?.folder_id, None);
    assert_eq!(Folder::query().count().await?, 2);

    Ok(())
}

#[laravel::test]
async fn skips_song_outside_media_path(_app: Application) -> laravel::Result<()> {
    let media = tempfile::tempdir()?;
    set_media_path(media.path()).await?;
    // A path that doesn't sit under the media path, which must not become browsable folders.
    let mut song = create!(Song::factory() {
        path: "/etc/passwd-themed/album/track.mp3",
        storage: SongStorageType::Local,
    })
    .await?;

    MediaBrowser::default()
        .maybe_create_folder_structure_for_song(&mut song)
        .await?;

    assert_eq!(Song::find_or_fail(song.id).await?.folder_id, None);
    assert_eq!(Folder::query().count().await?, 0);

    Ok(())
}

// ScannerCacheStrategyTest

#[laravel::test]
async fn remember_caches_value_does_not_recompute_on_subsequent_calls() {
    let mut cache = ScannerCache::new(3);
    let mut counter = 0;

    for _ in 0..2 {
        let value = cache
            .remember("key", || {
                counter += 1;
                async { Ok::<_, ()>(42) }
            })
            .await;
        assert_eq!(value, Ok(42));
    }

    assert_eq!(counter, 1, "the callback runs once for the same key");
}

#[laravel::test]
async fn different_keys_are_cached_independently() {
    let mut cache = ScannerCache::new(3);

    assert_eq!(cache.remember("a", || async { Ok::<_, ()>("foo") }).await, Ok("foo"));
    assert_eq!(cache.remember("b", || async { Ok::<_, ()>("bar") }).await, Ok("bar"));
    assert_eq!(cache.remember("a", || async { Ok::<_, ()>("baz") }).await, Ok("foo"));
    assert_eq!(cache.remember("b", || async { Ok::<_, ()>("qux") }).await, Ok("bar"));
}

#[laravel::test]
async fn evicts_oldest_entry_after_cache_exceeds_max_size() {
    let mut cache = ScannerCache::new(3);
    for i in 1..=3 {
        cache
            .remember(&format!("k{i}"), || async move { Ok::<_, ()>(i) })
            .await
            .unwrap();
    }

    let k1 = cache.remember("k1", || async { panic!("k1 is still cached") }).await;
    assert_eq!(k1, Ok::<_, ()>(1));

    cache.remember("k4", || async { Ok::<_, ()>(4) }).await.unwrap();

    assert_eq!(cache.remember("k1", || async { Ok::<_, ()>(9999) }).await, Ok(9999));
}

// ScanConfiguration::resolveIgnoredTags

#[laravel::test]
async fn resolve_ignored_tags() {
    let none: &[&str] = &[];

    assert_eq!(
        ScanConfiguration::resolve_ignored_tags(&["genre, year", "genre"], none),
        Ok(vec!["genre".to_owned(), "year".to_owned()])
    );
    assert_eq!(
        ScanConfiguration::resolve_ignored_tags(
            none,
            &["title,title_sort,album,artist,albumartist,track,disc,year,genre"]
        ),
        Ok(vec!["cover".to_owned(), "lyrics".to_owned()])
    );
    assert_eq!(
        ScanConfiguration::resolve_ignored_tags(none, &["nope,title"])
            .unwrap_err()
            .to_string(),
        "Unknown tag(s): nope"
    );
    assert_eq!(
        ScanConfiguration::resolve_ignored_tags(&["year"], &["title"])
            .unwrap_err()
            .to_string(),
        "Use either --ignore or --only, not both."
    );
    assert_eq!(
        ScanConfiguration::resolve_ignored_tags(none, &[" , "])
            .unwrap_err()
            .to_string(),
        "Give at least one tag to --only."
    );
}

// koel:scan

#[laravel::test]
async fn scan_the_media_path(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("images").unwrap();
    set_media_path(&song_file("")).await?;
    admin().await?;

    app.command("koel:scan --force")
        .await
        .assert_successful()
        .assert_output_contains("9 new or updated song(s)")
        .assert_output_contains("1 invalid file(s)");
    app.command("koel:scan")
        .await
        .assert_successful()
        .assert_output_contains("9 unchanged song(s)");

    assert_eq!(Song::query().count().await?, 9);
    assert!(Song::query().filter(Song::is_public.eq(false)).count().await? == 0);

    Ok(())
}

// DirectoryScannerTest

/// A scan of the PHP tests' songs, `jobs` files at a time, with the config's owner.
async fn scan_songs(config: &ScanConfiguration, jobs: usize) -> laravel::Result<ScanSummary> {
    directory_scanner::scan(&song_file(""), config, jobs, |_| {}).await
}

async fn song_at(name: &str) -> laravel::Result<Song> {
    Song::query()
        .filter(Song::path.eq(song_file(name).to_string_lossy().into_owned()))
        .first_or_fail()
        .await
}

#[laravel::test]
async fn scan_the_songs_directory(_app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("images").unwrap();
    set_media_path(&song_file("")).await?;
    let events = event::fake().only::<MediaScanCompleted>();
    let owner = admin().await?;

    scan_songs(&ScanConfiguration::new(owner.id), 1).await?;

    // Standard MP3s at the root, and Ogg files and files in subfolders, are scanned.
    let full = song_at("full.mp3").await?;
    assert_eq!((full.track, full.owner_id), (Some(5), Some(owner.id)));
    let back_in_black = song_at("subdir/back-in-black.ogg").await?;
    assert_eq!(back_in_black.owner_id, Some(owner.id));
    // GitHub issue #380: the folder's folder.png is the album's cover.
    assert!(
        album_of(&back_in_black)
            .await?
            .cover
            .is_some_and(|cover| !cover.is_empty())
    );
    // The extension's case doesn't matter.
    song_at("subdir/uppercase-extension.MP3").await?;
    // Broken files aren't songs.
    assert!(song_at("fake.mp3").await.is_err());

    for name in ["Cuckoo", "Koel"] {
        let artist = Artist::query()
            .filter(Artist::raw_name.eq(name))
            .first_or_fail()
            .await?;
        assert_eq!(artist.user_id, Some(owner.id));
    }
    let album = Album::query()
        .filter(Album::raw_name.eq("Koel Testing Vol. 1"))
        .first_or_fail()
        .await?;
    assert_eq!(
        Artist::find_or_fail(album.artist_id.clone().unwrap()).await?.name(),
        "Koel"
    );

    // A compilation's song keeps its own artist; the album artist is the album's.
    let song = Song::query()
        .filter(Song::raw_title.eq("This song belongs to a compilation"))
        .first_or_fail()
        .await?;
    let compilation = album_of(&song).await?;
    let album_artist = Artist::find_or_fail(compilation.artist_id.clone().unwrap()).await?;
    assert_ne!(Some(album_artist.id.clone()), song.artist_id);
    assert_eq!(album_artist.name(), "Koel");
    assert_eq!(artist_of(&song).await?.name(), "Cuckoo");

    events.assert_dispatched::<MediaScanCompleted>();

    Ok(())
}

#[laravel::test]
async fn modified_file_is_rescanned(_app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("images").unwrap();
    set_media_path(&song_file("")).await?;
    let config = ScanConfiguration::new(admin().await?.id);
    scan_songs(&config, 1).await?;

    let mut song = song_at("full.mp3").await?;
    let mtime = song.mtime;
    update!(song { mtime: mtime + 1000 }).await?;

    scan_songs(&config, 1).await?;

    assert_eq!(song_at("full.mp3").await?.mtime, mtime);

    Ok(())
}

#[laravel::test]
async fn rescan_without_force_does_not_reset_data(_app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("images").unwrap();
    set_media_path(&song_file("")).await?;
    let config = ScanConfiguration::new(admin().await?.id);
    scan_songs(&config, 1).await?;

    let mut song = song_at("full.mp3").await?;
    update!(song {
        raw_title: "It's John Cena!".to_owned(),
        raw_lyrics: "Booom Wroooom".to_owned(),
    })
    .await?;

    scan_songs(&config, 1).await?;

    let song = song_at("full.mp3").await?;
    assert_eq!(
        (song.title(), song.raw_lyrics.as_str()),
        ("It's John Cena!".to_owned(), "Booom Wroooom")
    );

    Ok(())
}

#[laravel::test]
async fn force_scan_resets_data(_app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("images").unwrap();
    set_media_path(&song_file("")).await?;
    let owner = admin().await?;
    scan_songs(&ScanConfiguration::new(owner.id), 1).await?;

    let mut song = song_at("full.mp3").await?;
    update!(song {
        raw_title: "It's John Cena!".to_owned(),
        raw_lyrics: "Booom Wroooom".to_owned(),
    })
    .await?;

    let forced = ScanConfiguration {
        force: true,
        ..ScanConfiguration::new(admin().await?.id)
    };
    scan_songs(&forced, 1).await?;

    let song = song_at("full.mp3").await?;
    assert_ne!(song.title(), "It's John Cena!");
    assert_ne!(song.raw_lyrics, "Booom Wroooom");
    // The owner stays the first scan's.
    assert_eq!(song.owner_id, Some(owner.id));
    assert_eq!(artist_of(&song).await?.user_id, Some(owner.id));
    assert_eq!(album_of(&song).await?.user_id, Some(owner.id));

    Ok(())
}

#[laravel::test]
async fn ignored_tags_are_ignored_even_with_force_rescanning(_app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("images").unwrap();
    set_media_path(&song_file("")).await?;
    let owner = admin().await?;
    scan_songs(&ScanConfiguration::new(owner.id), 1).await?;

    let mut song = song_at("full.mp3").await?;
    update!(song {
        raw_title: "It's John Cena!".to_owned(),
        raw_lyrics: "Booom Wroooom".to_owned(),
    })
    .await?;

    let config = ScanConfiguration {
        ignores: vec!["title".to_owned()],
        force: true,
        ..ScanConfiguration::new(owner.id)
    };
    scan_songs(&config, 1).await?;

    let song = song_at("full.mp3").await?;
    assert_eq!(song.title(), "It's John Cena!");
    assert_ne!(song.raw_lyrics, "Booom Wroooom");

    Ok(())
}

#[laravel::test]
async fn scan_all_tags_for_new_files_regardless_of_ignored_option(_app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("images").unwrap();
    set_media_path(&song_file("")).await?;
    let owner = admin().await?;
    scan_songs(&ScanConfiguration::new(owner.id), 1).await?;
    let song = song_at("full.mp3").await?;
    let before = without_keys(serde_json::to_value(&song)?, &["id", "created_at", "updated_at"]);
    song.delete().await?;

    let config = ScanConfiguration {
        ignores: vec!["title".to_owned(), "disc".to_owned(), "track".to_owned()],
        force: true,
        ..ScanConfiguration::new(owner.id)
    };
    scan_songs(&config, 1).await?;

    let after = without_keys(
        serde_json::to_value(song_at("full.mp3").await?)?,
        &["id", "created_at", "updated_at"],
    );
    assert_eq!(after, before);

    Ok(())
}

fn without_keys(mut value: serde_json::Value, keys: &[&str]) -> serde_json::Value {
    if let Some(object) = value.as_object_mut() {
        for key in keys {
            object.remove(*key);
        }
    }

    value
}

#[laravel::test]
async fn hidden_files_and_folders_are_ignored_if_configured_so(_app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("images").unwrap();
    set_media_path(&song_file("")).await?;

    scan_songs(&ScanConfiguration::new(admin().await?.id), 1).await?;

    assert_eq!(
        Album::query()
            .filter(Album::raw_name.eq("Hidden Album"))
            .count()
            .await?,
        0
    );

    Ok(())
}

fn with_dot_files() -> Application {
    app::testing::configure().with_env("IGNORE_DOT_FILES", "false").create()
}

#[laravel::test(app = with_dot_files)]
async fn hidden_files_and_folders_are_scanned_if_configured_so(_app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("images").unwrap();
    set_media_path(&song_file("")).await?;

    scan_songs(&ScanConfiguration::new(admin().await?.id), 1).await?;

    assert_eq!(
        Album::query()
            .filter(Album::raw_name.eq("Hidden Album"))
            .count()
            .await?,
        1
    );

    Ok(())
}

#[laravel::test]
async fn a_missing_media_path_fails_the_scan_without_completing_it(_app: Application) -> laravel::Result<()> {
    let events = event::fake().only::<MediaScanCompleted>();
    let missing = tempfile::tempdir()?.path().join("gone");

    let scanned = directory_scanner::scan(&missing, &ScanConfiguration::new(admin().await?.id), 2, |_| {}).await;

    assert!(scanned.is_err());
    events.assert_not_dispatched::<MediaScanCompleted>();
    assert_eq!(laravel::db::table("scanned_files").count().await?, 0);

    Ok(())
}

#[laravel::test]
async fn scan_reports_what_it_found_and_leaves_no_scanned_files_behind(_app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("images").unwrap();
    set_media_path(&song_file("")).await?;
    let events = event::fake().only::<MediaScanCompleted>();
    let mut progress = Vec::new();

    let summary = directory_scanner::scan(&song_file(""), &ScanConfiguration::new(admin().await?.id), 3, |event| {
        progress.push(match event {
            ScanProgress::PathsGathered(count) => format!("gathered {count}"),
            ScanProgress::Scanned(result) => result.to_string(),
        });
    })
    .await?;

    assert_eq!(summary.success_count as u64, Song::query().count().await?);
    assert_eq!((summary.skipped_count, summary.error_count), (0, 1));
    assert_eq!(progress.len(), 11);
    assert_eq!(progress[0], "gathered 10");
    assert_eq!(laravel::db::table("scanned_files").count().await?, 0);
    events.assert_dispatched_where::<MediaScanCompleted>(|event| event.summary == summary);

    Ok(())
}

/// The library's rows without IDs and timestamps, foreign keys as the names they point to, and
/// stored images as whether they're set.
async fn library_snapshot() -> laravel::Result<Vec<String>> {
    use std::collections::HashMap;

    let drop = ["id", "public_id", "created_at", "updated_at"];
    let artists: HashMap<String, String> = Artist::query()
        .get()
        .await?
        .into_iter()
        .map(|artist| (artist.id.to_string(), artist.name()))
        .collect();
    let albums: HashMap<String, String> = Album::query()
        .get()
        .await?
        .into_iter()
        .map(|album| (album.id.to_string(), album.name()))
        .collect();
    let folders: HashMap<String, String> = Folder::query()
        .get()
        .await?
        .into_iter()
        .map(|folder| (folder.id.to_string(), folder.path.clone()))
        .collect();
    let named = |map: &HashMap<String, String>, value: &serde_json::Value| match value {
        serde_json::Value::String(id) => serde_json::Value::String(map[id].clone()),
        other => other.clone(),
    };
    let is_set = |value: &serde_json::Value| serde_json::Value::Bool(value.as_str().is_some_and(|v| !v.is_empty()));

    let mut rows = Vec::new();
    for artist in Artist::query().get().await? {
        let mut row = without_keys(serde_json::to_value(&artist)?, &drop);
        row["image"] = is_set(&row["image"]);
        rows.push(format!("artist {row}"));
    }
    for album in Album::query().get().await? {
        let mut row = without_keys(serde_json::to_value(&album)?, &drop);
        row["artist_id"] = named(&artists, &row["artist_id"]);
        for image in ["cover", "small_cover"] {
            row[image] = is_set(&row[image]);
        }
        rows.push(format!("album {row}"));
    }
    for folder in Folder::query().get().await? {
        let mut row = without_keys(serde_json::to_value(&folder)?, &drop);
        row["parent_id"] = named(&folders, &row["parent_id"]);
        rows.push(format!("folder {row}"));
    }
    for song in Song::query().get().await? {
        let genre = song
            .genres()
            .get()
            .await?
            .into_iter()
            .map(|genre| genre.name)
            .collect::<Vec<_>>();
        let mut row = without_keys(serde_json::to_value(&song)?, &drop);
        row["album_id"] = named(&albums, &row["album_id"]);
        row["artist_id"] = named(&artists, &row["artist_id"]);
        row["folder_id"] = named(&folders, &row["folder_id"]);
        rows.push(format!("song {row} {genre:?}"));
    }
    rows.sort();

    Ok(rows)
}

#[laravel::test]
async fn parallel_scans_write_the_same_rows_as_sequential_ones(_app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("images").unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/audio")
        .canonicalize()?;
    set_media_path(&fixtures).await?;
    let config = ScanConfiguration {
        force: true,
        ..ScanConfiguration::new(admin().await?.id)
    };

    let mut snapshots = Vec::new();
    for jobs in [1, 4] {
        laravel::db::table("songs").delete().await?;
        laravel::db::table("folders").delete().await?;
        library_manager::prune(false).await?;

        let summary = directory_scanner::scan(&fixtures, &config, jobs, |_| {}).await?;
        snapshots.push((summary.success_count, summary.error_count, library_snapshot().await?));
    }

    assert!(snapshots[0].0 > 30, "the fixtures were scanned");
    assert_eq!(snapshots[0], snapshots[1]);

    Ok(())
}

// ScannedFileServiceTest

async fn record_scan(results: impl IntoIterator<Item = ScanResult>) -> laravel::Result<ScanSummary> {
    let mut recorder = recorder::start_scan().await?;
    for result in results {
        recorder.record(result).await?;
    }

    recorder.finish().await
}

#[laravel::test]
async fn starting_a_scan_clears_scans_abandoned_for_a_day(app: Application) -> laravel::Result<()> {
    let scanned = |scan_id: String| async move {
        laravel::db::table("scanned_files")
            .filter(laravel::db::col("scan_id").eq(scan_id))
            .count()
            .await
    };

    let abandoned = record_scan([ScanResult::success("/media/foo.mp3")]).await?.scan_id;
    app.travel(25.hours());
    let running = record_scan([ScanResult::success("/media/foo.mp3")]).await?.scan_id;
    app.travel(2.hours());

    recorder::start_scan().await?;

    assert_eq!((scanned(abandoned).await?, scanned(running).await?), (0, 1));

    Ok(())
}

#[laravel::test]
async fn recording_flushes_in_batches(_app: Application) -> laravel::Result<()> {
    let mut recorder = recorder::start_scan().await?;

    for i in 1..=501 {
        recorder.record(ScanResult::success(format!("/media/{i}.mp3"))).await?;
    }
    assert_eq!(laravel::db::table("scanned_files").count().await?, 500);

    let summary = recorder.finish().await?;
    assert_eq!(laravel::db::table("scanned_files").count().await?, 501);
    assert_eq!(summary.success_count, 501);

    Ok(())
}

// DeleteNonExistingRecordsPostSyncTest

/// The warnings and infos koel logs while `run` runs.
#[derive(Clone, Default)]
struct Logs(std::sync::Arc<std::sync::Mutex<Vec<(tracing::Level, String)>>>);

impl Logs {
    fn capture() -> (Self, tracing::subscriber::DefaultGuard) {
        let logs = Self::default();
        let guard = app::testing::log_to(logs.clone());

        (logs, guard)
    }

    fn at(&self, level: tracing::Level) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|(logged, _)| *logged == level)
            .map(|(_, message)| message.clone())
            .collect()
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Logs {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        struct Message(String);
        impl tracing::field::Visit for Message {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    self.0 = format!("{value:?}");
                }
            }
        }

        if event.metadata().target().starts_with("app") {
            let mut message = Message(String::new());
            event.record(&mut message);
            self.0.lock().unwrap().push((*event.metadata().level(), message.0));
        }
    }
}

async fn delete_missing(results: impl IntoIterator<Item = ScanResult>) -> laravel::Result<()> {
    completion::delete_non_existing_records_post_scan(&record_scan(results).await?).await
}

async fn song_exists(song: &Song) -> laravel::Result<bool> {
    Ok(Song::find(song.id.clone()).await?.is_some())
}

#[laravel::test]
async fn handle_does_not_delete_cloud_entries(_app: Application) -> laravel::Result<()> {
    for storage in [
        SongStorageType::S3,
        SongStorageType::S3Lambda,
        SongStorageType::Dropbox,
        SongStorageType::Sftp,
        SongStorageType::WebDav,
    ] {
        let song = create!(Song::factory() { storage: storage }).await?;
        delete_missing([ScanResult::success("/media/other.mp3")]).await?;

        assert!(song_exists(&song).await?, "{storage:?}");
    }

    Ok(())
}

#[laravel::test]
async fn handle_does_not_delete_episodes(_app: Application) -> laravel::Result<()> {
    let episode = Song::factory().as_episode().create().await?;

    delete_missing([ScanResult::success("/media/other.mp3")]).await?;

    assert!(song_exists(&episode).await?);

    Ok(())
}

#[laravel::test]
async fn handle_deletes_the_local_songs_a_scan_did_not_find(_app: Application) -> laravel::Result<()> {
    let songs = Song::factory().count(4).create().await?;

    delete_missing([
        ScanResult::success(songs[0].path.clone()),
        ScanResult::skipped(songs[3].path.clone()),
    ])
    .await?;

    let mut kept = Vec::new();
    for song in &songs {
        kept.push(song_exists(song).await?);
    }
    assert_eq!(kept, [true, false, false, true]);

    Ok(())
}

#[laravel::test]
async fn removing_songs_marks_the_library_changed(app: Application) -> laravel::Result<()> {
    let songs = Song::factory().count(2).create().await?;
    let before = library_summary_service::get_library_changed_at().await?;
    app.travel(1.second());

    delete_missing([ScanResult::success(songs[0].path.clone())]).await?;

    let after = library_summary_service::get_library_changed_at().await?;
    assert!(after.is_some() && after != before);
    assert_eq!(Song::query().count().await?, 1);

    Ok(())
}

#[laravel::test]
async fn prunes_albums_and_artists_left_empty_by_the_scan(_app: Application) -> laravel::Result<()> {
    let album = Album::factory().create().await?;
    let artist = Artist::find_or_fail(album.artist_id.clone().unwrap()).await?;
    let song =
        create!(Song::factory() { album_id: Some(album.id.clone()), artist_id: Some(artist.id.clone()) }).await?;
    let unaffected = Album::factory().create().await?;
    let kept = create!(Song::factory() {
        album_id: Some(unaffected.id.clone()),
        artist_id: unaffected.artist_id.clone(),
    })
    .await?;

    delete_missing([ScanResult::success(kept.path.clone())]).await?;

    assert!(!song_exists(&song).await?);
    assert!(Album::find(album.id.clone()).await?.is_none());
    assert!(Artist::find(artist.id.clone()).await?.is_none());
    assert!(Album::find(unaffected.id.clone()).await?.is_some());

    Ok(())
}

#[laravel::test]
async fn prunes_albums_and_artists_orphaned_by_prior_song_deletions(_app: Application) -> laravel::Result<()> {
    let album = Album::factory().create().await?;
    let artist_id = album.artist_id.clone().unwrap();
    let genre = app::models::Genre::factory().create().await?;

    delete_missing([]).await?;

    assert!(Album::find(album.id.clone()).await?.is_none());
    assert!(Artist::find(artist_id).await?.is_none());
    assert!(app::models::Genre::find(genre.id).await?.is_none());

    Ok(())
}

#[laravel::test]
async fn refuses_to_delete_everything_when_a_scan_returns_nothing(_app: Application) -> laravel::Result<()> {
    let songs = Song::factory().count(3).create().await?;
    let (logs, _guard) = Logs::capture();

    delete_missing([]).await?;

    for song in &songs {
        assert!(song_exists(song).await?);
    }
    let warnings = logs.at(tracing::Level::WARN);
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("Refusing to delete"));

    Ok(())
}

#[laravel::test]
async fn logs_how_many_songs_were_removed(_app: Application) -> laravel::Result<()> {
    let songs = Song::factory().count(3).create().await?;
    let (logs, _guard) = Logs::capture();

    delete_missing([ScanResult::success(songs[0].path.clone())]).await?;

    assert_eq!(
        logs.at(tracing::Level::INFO),
        ["Removed 2 song(s) no longer found in the media directory."]
    );

    Ok(())
}

#[laravel::test]
async fn logs_nothing_when_no_song_was_removed(_app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    let (logs, _guard) = Logs::capture();

    delete_missing([ScanResult::success(song.path.clone())]).await?;

    assert!(logs.at(tracing::Level::INFO).is_empty());

    Ok(())
}

#[laravel::test]
async fn deletes_nothing_once_the_scanned_files_are_cleared(_app: Application) -> laravel::Result<()> {
    let songs = Song::factory().count(2).create().await?;
    let summary = record_scan([ScanResult::success(songs[0].path.clone())]).await?;

    recorder::delete_scanned_files(&summary.scan_id).await?;
    completion::delete_non_existing_records_post_scan(&summary).await?;

    assert!(song_exists(&songs[0]).await? && song_exists(&songs[1]).await?);

    Ok(())
}

// WriteSyncLogTest

/// An application whose storage directory is a temporary one, with `env` set.
fn with_temporary_storage(env: &[(&str, &str)]) -> Application {
    let root = tempfile::tempdir().unwrap().keep();
    std::fs::create_dir_all(root.join("rust")).unwrap();
    std::fs::create_dir_all(root.join("storage/logs")).unwrap();

    app::testing::configure()
        .with_env("APP_BASE_PATH", root.join("rust").to_string_lossy().into_owned())
        .with_envs(env.iter().map(|(key, value)| (*key, *value)))
        .create()
}

fn logging_errors() -> Application {
    with_temporary_storage(&[("SYNC_LOG_LEVEL", "error")])
}

fn logging_errors_keeping_two() -> Application {
    with_temporary_storage(&[("SYNC_LOG_LEVEL", "error"), ("SCAN_LOG_MAX_FILES", "2")])
}

fn logging_errors_keeping_all() -> Application {
    with_temporary_storage(&[("SYNC_LOG_LEVEL", "error"), ("SCAN_LOG_MAX_FILES", "0")])
}

fn logging_errors_with_bad_retention() -> Application {
    with_temporary_storage(&[("SYNC_LOG_LEVEL", "error"), ("SCAN_LOG_MAX_FILES", "abc")])
}

fn logging_all() -> Application {
    with_temporary_storage(&[("SYNC_LOG_LEVEL", "all")])
}

fn logs_directory() -> PathBuf {
    app::helpers::storage_path().join("logs")
}

/// What the PHP test's createSyncCompleteEvent records, at 2021-01-02 12:34:56.
async fn write_log_of_a_mixed_scan(app: &Application) -> laravel::Result<()> {
    app.travel_to("2021-01-02T12:34:56Z".parse::<laravel::time::Timestamp>()?);
    let summary = record_scan([
        ScanResult::success("/media/foo.mp3"),
        ScanResult::error("/media/baz.mp3", Some("Something went wrong".to_owned())),
        ScanResult::error("/media/qux.mp3", Some("Something went horribly wrong".to_owned())),
        ScanResult::skipped("/media/bar.mp3"),
    ])
    .await?;
    completion::write_scan_log(&summary).await;

    Ok(())
}

fn scan_logs() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(logs_directory())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("sync-"))
        .collect();
    names.sort();

    names
}

fn php_fixture(name: &str) -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../tests/fixtures")
            .join(name),
    )
    .unwrap()
}

#[laravel::test(app = logging_errors)]
async fn handle_writes_nothing_when_there_is_nothing_to_report(app: Application) -> laravel::Result<()> {
    app.travel_to("2021-01-02T12:34:56Z".parse::<laravel::time::Timestamp>()?);
    let summary = record_scan([
        ScanResult::success("/media/foo.mp3"),
        ScanResult::skipped("/media/bar.mp3"),
    ])
    .await?;

    completion::write_scan_log(&summary).await;

    assert!(scan_logs().is_empty());

    Ok(())
}

#[laravel::test(app = logging_errors_keeping_two)]
async fn handle_prunes_older_logs_beyond_the_retention(app: Application) -> laravel::Result<()> {
    for stamp in ["20200101-000000", "20200102-000000", "20200103-000000"] {
        std::fs::write(logs_directory().join(format!("sync-{stamp}.log")), "old")?;
    }

    write_log_of_a_mixed_scan(&app).await?;

    assert_eq!(scan_logs(), ["sync-20200103-000000.log", "sync-20210102-123456.log"]);

    Ok(())
}

#[laravel::test(app = logging_errors_with_bad_retention)]
async fn handle_falls_back_to_the_default_retention_when_the_setting_is_invalid(
    app: Application,
) -> laravel::Result<()> {
    for day in 1..=31 {
        std::fs::write(logs_directory().join(format!("sync-202001{day:02}-000000.log")), "old")?;
    }

    write_log_of_a_mixed_scan(&app).await?;

    let logs = scan_logs();
    assert_eq!(logs.len(), 30);
    assert_eq!(logs[0], "sync-20200103-000000.log");

    Ok(())
}

#[laravel::test]
async fn invalid_retentions_fall_back_to_thirty() {
    for (value, expected) in [
        ("", 30),
        ("abc", 30),
        ("-1", 30),
        ("05", 30),
        ("2", 2),
        (" +7 ", 7),
        ("0", 0),
    ] {
        let app = app::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_env("SCAN_LOG_MAX_FILES", value)
            .create();

        assert_eq!(
            app.config().section::<app::config::koel::Koel>().scan_log_max_files,
            expected,
            "{value:?}"
        );
    }
}

#[laravel::test(app = logging_errors_keeping_all)]
async fn handle_keeps_every_log_when_retention_is_zero(app: Application) -> laravel::Result<()> {
    std::fs::write(logs_directory().join("sync-20200101-000000.log"), "old")?;

    write_log_of_a_mixed_scan(&app).await?;

    assert_eq!(scan_logs(), ["sync-20200101-000000.log", "sync-20210102-123456.log"]);

    Ok(())
}

#[laravel::test(app = logging_all)]
async fn handle_with_log_level_all(app: Application) -> laravel::Result<()> {
    write_log_of_a_mixed_scan(&app).await?;

    assert_eq!(
        std::fs::read_to_string(logs_directory().join("sync-20210102-123456.log"))?,
        php_fixture("sync-log-all.log")
    );

    Ok(())
}

#[laravel::test(app = logging_errors)]
async fn handle_with_log_level_error(app: Application) -> laravel::Result<()> {
    write_log_of_a_mixed_scan(&app).await?;

    assert_eq!(
        std::fs::read_to_string(logs_directory().join("sync-20210102-123456.log"))?,
        php_fixture("sync-log-error.log")
    );

    Ok(())
}

// MediaScanCompletedTest

#[laravel::test]
async fn dispatching_media_scan_completed_pushes_nothing_onto_the_queue(_app: Application) -> laravel::Result<()> {
    let queue = queue::fake();

    MediaScanCompleted {
        summary: ScanSummary {
            scan_id: "scan-id".to_owned(),
            success_count: 1,
            ..ScanSummary::default()
        },
    }
    .dispatch()
    .await?;

    queue.assert_nothing_pushed();

    Ok(())
}

// ScanCommandTest, and the ScanChunkCommandTest cases that still apply, through --jobs

#[laravel::test]
async fn stores_canonical_media_path_when_asked_for_one(app: Application) -> laravel::Result<()> {
    let media = tempfile::tempdir()?;
    Setting::set("media_path", "", None).await?;
    admin().await?;

    app.command("koel:scan")
        .expects_question(
            "Absolute path to your media directory",
            format!("{}//", media.path().display()),
        )
        .await
        .assert_successful();

    assert_eq!(
        Setting::get("media_path", None).await?,
        Some(serde_json::json!(media.path().canonicalize()?.to_string_lossy()))
    );

    Ok(())
}

#[laravel::test]
async fn fails_without_asking_when_no_media_path_is_set_and_not_interactive(app: Application) -> laravel::Result<()> {
    Setting::set("media_path", "", None).await?;

    app.command("koel:scan --no-interaction").await.assert_exit_code(2);

    assert_eq!(Setting::get("media_path", None).await?, Some(serde_json::json!("")));

    Ok(())
}

#[laravel::test]
async fn ignore_comma_separated_tags(app: Application) -> laravel::Result<()> {
    let media = tempfile::tempdir()?;
    set_media_path(media.path()).await?;
    admin().await?;

    app.command_args(["koel:scan", "--ignore", "title, album", "--ignore", "genre"])
        .await
        .assert_successful()
        .assert_output_contains("Ignoring tag(s): album, genre, title");

    Ok(())
}

#[laravel::test]
async fn scan_only_the_given_tags(app: Application) -> laravel::Result<()> {
    let media = tempfile::tempdir()?;
    set_media_path(media.path()).await?;
    admin().await?;

    app.command_args(["koel:scan", "--only", "track, year"])
        .await
        .assert_successful()
        .assert_output_contains(
            "Ignoring tag(s): album, albumartist, artist, cover, disc, genre, lyrics, title, title_sort",
        );

    Ok(())
}

#[laravel::test]
async fn refuse_invalid_tag_options(app: Application) -> laravel::Result<()> {
    let media = tempfile::tempdir()?;
    set_media_path(media.path()).await?;

    for args in [
        &["koel:scan", "--only", "track", "--ignore", "title"][..],
        &["koel:scan", "--only", "track,tempo"],
        &["koel:scan", "--only", ","],
    ] {
        app.command_args(args.iter().copied()).await.assert_exit_code(2);
    }

    Ok(())
}

#[laravel::test]
async fn scan_with_parallel_workers_for_the_given_owner(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("images").unwrap();
    set_media_path(&song_file("")).await?;
    admin().await?;
    let owner = User::factory().create().await?;

    app.command(&format!("koel:scan --jobs 2 --owner {} --private", owner.id))
        .await
        .assert_successful()
        .assert_output_contains("with 2 parallel workers")
        .assert_output_contains(&format!("Setting owner to {} (ID {}).", owner.name, owner.id))
        .assert_output_contains("9 new or updated song(s)");

    let songs = Song::query().get().await?;
    assert_eq!(songs.len(), 9);
    assert!(
        songs
            .iter()
            .all(|song| song.owner_id == Some(owner.id) && !song.is_public)
    );

    app.command("koel:scan --owner 987654").await.assert_exit_code(2);

    Ok(())
}

#[laravel::test]
async fn verbose_scans_list_each_file(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("images").unwrap();
    set_media_path(&song_file("")).await?;
    admin().await?;

    app.command("koel:scan -V")
        .await
        .assert_successful()
        .assert_output_contains("subdir/back-in-black.ogg OK")
        .assert_output_contains("fake.mp3 ERROR");

    Ok(())
}
