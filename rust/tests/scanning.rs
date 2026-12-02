//! Writing scanned files into the library. Ports tests/Integration/Services/Scanners/
//! IndividualFileHandlerTest.php, the createOrUpdateSongFromScan cases of
//! tests/Integration/Services/SongServiceTest.php, the cover cases of
//! tests/Integration/Services/AlbumServiceTest.php, tests/Integration/Observers/AlbumObserverTest.php,
//! the folder cases of tests/Integration/Services/MediaBrowserTest.php,
//! tests/Unit/Jobs/GenerateAlbumSmallCoverJobTest.php and
//! tests/Unit/Services/Scanners/ScannerCacheStrategyTest.php, plus `koel:scan` on the PHP tests'
//! songs. The side-by-side check against PHP is scripts/parity/scan/run.py.

use std::path::{Path, PathBuf};

use app::enums::{ScanResultType, SongStorageType};
use app::jobs::{GenerateAlbumSmallCover, GenerateAlbumThumbnail};
use app::media::scanning::cache::ScannerCache;
use app::media::scanning::tags::{FileScanner, ScanInformation};
use app::media::scanning::{IndividualFileHandler, ScanConfiguration};
use app::models::{Album, Artist, DuplicateUpload, Folder, Setting, Song, User};
use app::services::album_service;
use app::services::media_browser::MediaBrowser;
use app::services::song_service::SongService;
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
