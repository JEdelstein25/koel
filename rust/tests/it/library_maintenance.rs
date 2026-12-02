//! The library maintenance commands. Ports tests/Feature/Commands/{PruneLibraryCommandTest,
//! ExtractFoldersCommandTest,FillFileSizesCommandTest,GenerateSmallCoversCommandTest,
//! CleanUpTempFilesCommandTest}.php and the prune cases of tests/Integration/Services/
//! LibraryManagerTest.php (the search-index cases don't apply: Rust's search engine reads the
//! tables). PHP mocks MediaBrowser and AlbumService; these tests check the rows and images instead.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use app::enums::SongStorageType;
use app::models::{Album, Artist, Folder, Genre, Setting, Song, User, UuidKey};
use app::services::{library_manager, library_summary_service};
use laravel::db::{self, col};
use laravel::model::create;
use laravel::storage;
use laravel::testing::prelude::*;

fn song_file(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tests/songs")
        .join(name)
        .canonicalize()
        .unwrap()
}

fn s3_storage() -> Application {
    app::testing::configure().with_env("STORAGE_DRIVER", "s3").create()
}

// PruneLibraryCommandTest and LibraryManagerTest

#[laravel::test]
async fn prune_empty_artists_albums_and_genres(app: Application) -> laravel::Result<()> {
    let empty_album = Album::factory().create().await?;
    let empty_artist = Artist::factory().create().await?;
    let empty_genre = Genre::factory().create().await?;
    let album_with_songs = Album::factory().create().await?;
    let song = create!(Song::factory() { album: &album_with_songs }).await?;
    let genre_with_songs = Genre::factory().create().await?;
    song.genres().attach(&[genre_with_songs.id]).await?;
    // An album's own artist, without songs of its own, stays while the album has songs.
    let album_artist_id = album_with_songs.artist_id.clone().unwrap();
    let empties_before = library_manager::prune(true).await?;

    app.command("koel:prune")
        .await
        .assert_successful()
        .assert_output_contains(&format!(
            "{} empty artist(s), {} album(s), and 1 genre(s) removed.",
            empties_before.artists.len(),
            empties_before.albums.len()
        ));

    app.assert_model_missing(&empty_album).await;
    app.assert_model_missing(&empty_artist).await;
    app.assert_model_missing(&empty_genre).await;
    app.assert_model_exists(&album_with_songs).await;
    app.assert_model_exists(&genre_with_songs).await;
    assert!(Artist::find(album_artist_id).await?.is_some());

    Ok(())
}

#[laravel::test]
async fn dry_run_lists_without_deleting(app: Application) -> laravel::Result<()> {
    // Leave only the rows this test makes empty.
    library_manager::prune(false).await?;
    let artist = create!(Artist::factory() { raw_name: "Lonely Artist" }).await?;
    let album = create!(Album::factory() { raw_name: "Lonely Album", artist: &artist }).await?;
    let genre = create!(Genre::factory() { name: "Lonely Genre" }).await?;

    app.command("koel:prune --dry-run")
        .await
        .assert_successful()
        .assert_output_contains("Dry run: no changes made.")
        .assert_output_contains("Found 0 empty artist(s), 1 empty album(s), and 1 empty genre(s).")
        .assert_output_contains(&format!("Album: Lonely Album (ID: {}}})", album.id))
        .assert_output_contains(&format!("Genre: Lonely Genre (ID: {})", genre.public_id))
        .assert_output_missing("Artist:");

    app.assert_model_exists(&artist).await;
    app.assert_model_exists(&album).await;
    app.assert_model_exists(&genre).await;

    // Once the album is gone, its artist is empty too.
    db::table("albums").filter(col("id").eq(album.id.to_string())).delete().await?;
    app.command("koel:prune --dry-run")
        .await
        .assert_output_contains(&format!("Artist: Lonely Artist (ID: {})", artist.id));

    Ok(())
}

#[laravel::test]
async fn prune_empty_genres_returns_the_removed_genres(app: Application) -> laravel::Result<()> {
    let empty_genre = Genre::factory().create().await?;
    let genre_with_songs = Genre::factory().create().await?;
    let song = Song::factory().create().await?;
    song.genres().attach(&[genre_with_songs.id]).await?;

    let removed = library_manager::prune_empty_genres().await?;

    assert_eq!(removed.iter().map(|genre| genre.id).collect::<Vec<_>>(), [empty_genre.id]);
    app.assert_model_missing(&empty_genre).await;
    app.assert_model_exists(&genre_with_songs).await;

    Ok(())
}

#[laravel::test]
async fn tidy_points_to_prune(app: Application) {
    app.command("koel:tidy")
        .await
        .assert_successful()
        .assert_output_contains("koel:tidy has been renamed. Use koel:prune instead.");
}

// ExtractFoldersCommandTest

#[laravel::test(app = s3_storage)]
async fn extract_folders_rejects_non_local_storage(app: Application) {
    app.command("koel:extract-folders").await.assert_exit_code(2);
}

#[laravel::test]
async fn extract_folders_fails_when_the_media_path_is_not_set(app: Application) -> laravel::Result<()> {
    Setting::set("media_path", "", None).await?;

    app.command("koel:extract-folders").await.assert_exit_code(2);

    Ok(())
}

#[laravel::test]
async fn extract_folders_from_song_paths(app: Application) -> laravel::Result<()> {
    Setting::set("media_path", "/tmp/media", None).await?;
    let song = create!(Song::factory() { path: "/tmp/media/Rock/Indie/song.mp3", folder_id: None::<UuidKey> }).await?;
    let on_s3 = create!(Song::factory() { path: "s3://koel/Jazz/song.mp3", storage: SongStorageType::S3 }).await?;

    app.command("koel:extract-folders")
        .await
        .assert_successful()
        .assert_output_contains("Extracting folders from the song paths...");

    let folder = Folder::find_or_fail(Song::find_or_fail(song.id).await?.folder_id.unwrap()).await?;
    assert_eq!(folder.path, "Rock/Indie");
    assert_eq!(
        Folder::find_or_fail(folder.parent_id.unwrap()).await?.path,
        "Rock"
    );
    assert!(Song::find_or_fail(on_s3.id).await?.folder_id.is_none());
    assert_eq!(Folder::query().count().await?, 2);

    Ok(())
}

// CollectTagsCommand

#[laravel::test(app = s3_storage)]
async fn collect_tags_rejects_non_local_storage(app: Application) {
    app.command("koel:tags:collect year").await.assert_exit_code(2);
}

#[laravel::test]
async fn collect_tags_rejects_tags_it_cannot_collect(app: Application) {
    app.command("koel:tags:collect year title lyrics title")
        .await
        .assert_exit_code(1)
        .assert_output_contains("Invalid tag(s): title, lyrics. Allowed tags are: year, genre.");
}

#[laravel::test]
async fn collect_tags_rescans_only_the_given_tags(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("images").unwrap();
    Setting::set("media_path", song_file("").to_string_lossy(), None).await?;
    User::factory().admin().create().await?;
    app.command("koel:scan --force").await.assert_successful();

    let song = Song::query()
        .filter(Song::year.is_not_null())
        .first()
        .await?
        .expect("a scanned song has a year");
    db::table("songs")
        .filter(col("id").eq(song.id.to_string()))
        .update(db::values! { year: 1066, title: "Renamed" })
        .await?;

    app.command("koel:tags:collect year")
        .await
        .assert_successful()
        .assert_output_contains("Ignoring tag(s): album, albumartist, artist, cover, disc, genre, lyrics, title, track");

    let rescanned = Song::find_or_fail(song.id).await?;
    assert_eq!(rescanned.year, song.year);
    assert_eq!(rescanned.title(), "Renamed");

    Ok(())
}

// FillFileSizesCommandTest

#[laravel::test]
async fn fill_missing_file_sizes(app: Application) -> laravel::Result<()> {
    library_summary_service::mark_library_changed().await?;
    let library_changed_at = library_summary_service::get_library_changed_at().await?;

    let song_with_file = create!(Song::factory() {
        file_size: None::<i64>,
        path: song_file("full.mp3").to_string_lossy(),
    })
    .await?;
    let song_without_file = create!(Song::factory() {
        file_size: None::<i64>,
        path: format!("{}/missing.mp3", song_file("").display()),
    })
    .await?;
    let episode = Song::factory().as_episode().create().await?;
    let song_on_s3 = create!(Song::factory() {
        file_size: None::<i64>,
        storage: SongStorageType::S3,
        path: "s3://koel/song.mp3",
    })
    .await?;

    let output = app.command("koel:fill-file-sizes").await;
    output.assert_successful();
    for (result, songs) in [
        ("Filled", 1),
        ("File not found", 1),
        ("Skipped (storage needs Koel Plus)", 1),
    ] {
        let row = output
            .output()
            .lines()
            .find(|line| line.contains(result))
            .unwrap_or_else(|| panic!("no {result} row"))
            .to_owned();
        assert!(row.contains(&format!(" {songs} ")), "{row}");
    }

    assert_eq!(
        Song::find_or_fail(song_with_file.id).await?.file_size,
        Some(std::fs::metadata(song_file("full.mp3"))?.len() as i64)
    );
    assert_eq!(Song::find_or_fail(song_without_file.id).await?.file_size, None);
    assert_eq!(Song::find_or_fail(episode.id).await?.file_size, None);
    assert_eq!(Song::find_or_fail(song_on_s3.id).await?.file_size, None);
    assert_ne!(library_summary_service::get_library_changed_at().await?, library_changed_at);

    Ok(())
}

#[laravel::test]
async fn fill_file_sizes_does_nothing_when_every_song_has_one(app: Application) -> laravel::Result<()> {
    Song::factory().create().await?;

    app.command("koel:fill-file-sizes")
        .await
        .assert_successful()
        .assert_output_contains("Every song already has a file size.");

    Ok(())
}

// GenerateSmallCoversCommandTest

#[laravel::test]
async fn generate_small_covers_for_albums_without_one(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("images").unwrap();
    disk.put("cover.png", std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/cover.png"))?)
        .await?;
    let without_small_cover = create!(Album::factory() { cover: "cover.png", small_cover: None::<String> }).await?;
    let with_small_cover = create!(Album::factory() { cover: "cover.png", small_cover: "small.webp" }).await?;
    let without_cover = create!(Album::factory() { cover: "", small_cover: None::<String> }).await?;
    // Its cover file is gone: the failure is reported and the command goes on.
    let missing_cover = create!(Album::factory() { cover: "gone.png", small_cover: None::<String> }).await?;

    app.command("koel:generate-small-covers").await.assert_successful();

    let small_cover = Album::find_or_fail(without_small_cover.id).await?.small_cover.unwrap();
    disk.assert_exists(&small_cover).await;
    assert_eq!(
        Album::find_or_fail(with_small_cover.id).await?.small_cover.as_deref(),
        Some("small.webp")
    );
    assert_eq!(Album::find_or_fail(without_cover.id).await?.small_cover, None);
    assert_eq!(Album::find_or_fail(missing_cover.id).await?.small_cover, None);

    Ok(())
}

// CleanUpTempFilesCommandTest

fn app_with_own_artifacts() -> Application {
    let directory = tempfile::tempdir().unwrap().keep();

    app::testing::configure()
        .with_env("ARTIFACTS_PATH", directory.to_string_lossy())
        .create()
}

fn temp_file(name: &str, age_minutes: u64) -> PathBuf {
    let path = app::helpers::artifact_path(Some(&format!("tmp/{name}")), true).unwrap();
    std::fs::write(&path, "content").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(age_minutes * 60))
        .unwrap();

    path
}

#[laravel::test(app = app_with_own_artifacts)]
async fn delete_old_temp_files(app: Application) {
    let old_file = temp_file("old-file.tmp", 1500);
    let old_nested_file = temp_file("nested/old-file.tmp", 1500);
    let new_file = temp_file("new-file.tmp", 0);

    app.command("koel:clean-up-temp-files")
        .await
        .assert_successful()
        .assert_output_contains(&format!("Deleted {}", old_file.display()))
        .assert_output_contains("Deleted 2 temporary files older than 1440 minutes.");

    assert!(!old_file.exists());
    assert!(!old_nested_file.exists());
    assert!(new_file.exists());

    app.command("koel:clean-up-temp-files")
        .await
        .assert_output_contains("No temporary files older than 1440 minutes to delete.");
}

#[laravel::test(app = app_with_own_artifacts)]
async fn respect_custom_age_option(app: Application) {
    let file = temp_file("medium-file.tmp", 30);
    let newer = temp_file("newer-file.tmp", 10);

    app.command("koel:clean-up-temp-files --age=20").await.assert_successful();

    assert!(!file.exists());
    assert!(newer.exists());
}
