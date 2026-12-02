//! Port of the delete cases of tests/Feature/SongTest.php and KoelPlus/SongTest.php, the delete
//! cases of tests/Integration/Services/SongServiceTest.php, and LibraryManagerTest's (and its
//! KoelPlus variant's) `handOverScannedLibraryOfUser`: `DELETE api/songs`,
//! `song_service::{delete_songs, delete_songs_by_user}` and
//! `library_manager::hand_over_scanned_library_of_user` (#219). Plus the files themselves: gone
//! from local storage and from the orb's S3 server.

use std::sync::Arc;

use app::enums::{Edition, SongStorageType};
use app::helpers::TestableIdentifier;
use app::events::LibraryChanged;
use app::jobs::{DeleteSongFiles, DeleteTranscodeFiles};
use app::models::{Album, Artist, Genre, Role, Song, Transcode, User};
use app::queries::Viewer;
use app::services::license::LicenseStatus;
use app::services::{library_manager, library_summary_service, song_service, token_manager};
use laravel::db;
use laravel::event;
use laravel::model::create;
use laravel::queue;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

async fn user(role: Role) -> laravel::Result<User> {
    let user = User::factory().create().await?;
    user.sync_role(role).await?;
    Ok(user)
}

async fn delete_as(app: &Application, user: &User, body: Value) -> laravel::Result<TestResponse> {
    Ok(app
        .delete("/api/songs")
        .token(token_manager::create_token(user, &["*"]).await?.plain_text_token)
        .header("accept", "application/json")
        .json(body)
        .await)
}

fn ids(songs: &[&Song]) -> Vec<db::Value<'static>> {
    songs.iter().map(|song| db::Value::Text(Some(song.id.to_string().into()))).collect()
}

async fn exists(song: &Song) -> laravel::Result<bool> {
    Ok(Song::find(song.id.clone()).await?.is_some())
}

async fn owned_songs(owner: &User, count: usize, public: bool) -> laravel::Result<Vec<Song>> {
    let mut songs = Vec::new();
    for _ in 0..count {
        songs.push(create!(Song::factory() { owner_id: owner.id, is_public: public }).await?);
    }
    Ok(songs)
}

fn sorted(mut values: Vec<String>) -> Vec<String> {
    values.sort();
    values
}

// ---- SongTest

#[laravel::test]
async fn delete(app: Application) -> laravel::Result<()> {
    let queue = queue::fake().only::<DeleteSongFiles>();
    let songs = [Song::factory().create().await?, Song::factory().create().await?];

    delete_as(&app, &user(Role::Admin).await?, json!({ "songs": [songs[0].id, songs[1].id] }))
        .await?
        .assert_no_content();

    for song in &songs {
        assert!(!exists(song).await?);
    }
    queue.assert_pushed_times::<DeleteSongFiles>(1);
    Ok(())
}

#[laravel::test]
async fn unauthorized_delete(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let songs = [Song::factory().create().await?, Song::factory().create().await?];

    delete_as(&app, &user(Role::User).await?, json!({ "songs": [songs[0].id, songs[1].id] }))
        .await?
        .assert_forbidden();

    for song in &songs {
        assert!(exists(song).await?);
    }
    queue.assert_not_pushed::<DeleteSongFiles>();
    Ok(())
}

#[laravel::test]
async fn episodes_and_unknown_songs_are_invalid(app: Application) -> laravel::Result<()> {
    let admin = user(Role::Admin).await?;
    let episode = Song::factory().as_episode().create().await?;
    let song = Song::factory().create().await?;

    for songs in [json!([episode.id]), json!([song.id, "00000000-0000-0000-0000-000000000000"]), json!([])] {
        delete_as(&app, &admin, json!({ "songs": songs }))
            .await?
            .assert_unprocessable();
    }

    assert!(exists(&episode).await? && exists(&song).await?);
    Ok(())
}

// ---- KoelPlus SongTest

#[laravel::test]
async fn delete_songs_policy(app: Application) -> laravel::Result<()> {
    plus(&app);
    let _queue = queue::fake();
    let current_user = user(Role::User).await?;
    let another_user = user(Role::User).await?;
    let external = owned_songs(&another_user, 2, false).await?;
    let body = |songs: &[&Song]| json!({ "songs": songs.iter().map(|song| song.id.to_string()).collect::<Vec<_>>() });

    // We can't delete songs that are not ours...
    delete_as(&app, &current_user, body(&[&external[0], &external[1]]))
        .await?
        .assert_forbidden();

    // ...even if some of the songs are ours.
    let own = owned_songs(&current_user, 2, true).await?;
    delete_as(&app, &current_user, body(&[&external[0], &external[1], &own[0], &own[1]]))
        .await?
        .assert_forbidden();
    assert!(exists(&own[0]).await?);

    // But we can delete our own songs, and an admin can't delete them (no admin bypass).
    let admin = user(Role::Admin).await?;
    delete_as(&app, &admin, body(&[&own[0]])).await?.assert_forbidden();
    delete_as(&app, &current_user, body(&[&own[0], &own[1]]))
        .await?
        .assert_no_content();
    assert!(!exists(&own[0]).await? && !exists(&own[1]).await?);
    Ok(())
}

// ---- SongServiceTest

#[laravel::test]
async fn delete_songs(_app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let songs = [Song::factory().create().await?, Song::factory().create().await?];

    song_service::delete_songs(&ids(&[&songs[0], &songs[1]])).await?;

    for song in &songs {
        assert!(!exists(song).await?);
    }
    let pushed = queue.pushed::<DeleteSongFiles>();
    assert_eq!(pushed.len(), 1);
    assert_eq!(
        sorted(pushed[0].files.iter().map(|file| file.location.clone()).collect()),
        sorted(songs.iter().map(|song| song.path.clone()).collect())
    );
    queue.assert_not_pushed::<DeleteTranscodeFiles>();
    Ok(())
}

#[laravel::test]
async fn delete_songs_by_user_prunes_the_library_once(_app: Application) -> laravel::Result<()> {
    let events = event::fake().only::<LibraryChanged>();
    let _queue = queue::fake();
    let album = Album::factory().create().await?;
    let owner = User::find_or_fail(album.user_id.expect("an owner")).await?;
    for _ in 0..501 {
        create!(Song::factory() { album: &album, owner_id: owner.id }).await?;
    }

    song_service::delete_songs_by_user(&owner).await?;

    assert_eq!(Song::query().count().await?, 0);
    events.assert_dispatched_times::<LibraryChanged>(1);
    Ok(())
}

#[laravel::test]
async fn delete_songs_removes_their_empty_albums_and_artists_right_away(_app: Application) -> laravel::Result<()> {
    let _events = event::fake().only::<LibraryChanged>();
    let _queue = queue::fake();
    let emptied_album = Album::factory().create().await?;
    let emptied_artist = Artist::find_or_fail(emptied_album.artist_id.clone().expect("an artist")).await?;
    let deleted = create!(Song::factory() { album: &emptied_album, artist: &emptied_artist }).await?;
    let kept_album = Album::factory().create().await?;
    let kept_artist = Artist::find_or_fail(kept_album.artist_id.clone().expect("an artist")).await?;
    let deleted_with_sibling = create!(Song::factory() { album: &kept_album, artist: &kept_artist }).await?;
    create!(Song::factory() { album: &kept_album, artist: &kept_artist }).await?;

    song_service::delete_songs(&ids(&[&deleted, &deleted_with_sibling])).await?;

    assert!(Album::find(emptied_album.id.clone()).await?.is_none());
    assert!(Artist::find(emptied_artist.id.clone()).await?.is_none());
    assert!(Album::find(kept_album.id.clone()).await?.is_some());
    assert!(Artist::find(kept_artist.id.clone()).await?.is_some());
    Ok(())
}

#[laravel::test]
async fn delete_songs_removes_their_empty_genres(_app: Application) -> laravel::Result<()> {
    let _events = event::fake().only::<LibraryChanged>();
    let _queue = queue::fake();
    let genre = Genre::factory().create().await?;
    let song = Song::factory().create().await?;
    song.sync_genres(&genre.name).await?;
    let genre = Genre::query().filter(db::col("name").eq(genre.name.as_str())).first().await?.expect("the genre");

    song_service::delete_songs(&ids(&[&song])).await?;

    assert!(Genre::find(genre.id).await?.is_none());
    Ok(())
}

#[laravel::test]
async fn delete_songs_removes_the_empty_album_artist_of_a_compilation(_app: Application) -> laravel::Result<()> {
    let _events = event::fake().only::<LibraryChanged>();
    let _queue = queue::fake();
    let compilation = Album::factory().create().await?;
    let album_artist = compilation.artist_id.clone().expect("an album artist");
    let track_artist = Artist::factory().create().await?;
    let song = create!(Song::factory() { album: &compilation, artist: &track_artist }).await?;

    song_service::delete_songs(&ids(&[&song])).await?;

    assert!(Artist::find(album_artist).await?.is_none());
    assert!(Artist::find(track_artist.id).await?.is_none());
    Ok(())
}

#[laravel::test]
async fn delete_songs_refreshes_the_song_count(_app: Application) -> laravel::Result<()> {
    let _queue = queue::fake();
    let viewer = Viewer::new(&user(Role::User).await?, Edition::Community).await?;
    let songs = [Song::factory().create().await?, Song::factory().create().await?];

    assert_eq!(library_summary_service::get_song_count(&viewer).await?, 2);

    song_service::delete_songs(&ids(&[&songs[0], &songs[1]])).await?;

    assert_eq!(library_summary_service::get_song_count(&viewer).await?, 0);
    Ok(())
}

#[laravel::test]
async fn delete_songs_with_transcodes(_app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let transcodes = [Transcode::factory().create().await?, Transcode::factory().create().await?];
    let mut songs = Vec::new();
    for transcode in &transcodes {
        songs.push(Song::find_or_fail(transcode.song_id.clone()).await?);
    }

    song_service::delete_songs(&ids(&[&songs[0], &songs[1]])).await?;

    let files = queue.pushed::<DeleteSongFiles>();
    assert_eq!(
        sorted(files[0].files.iter().map(|file| file.location.clone()).collect()),
        sorted(songs.iter().map(|song| song.path.clone()).collect())
    );
    let transcode_files = queue.pushed::<DeleteTranscodeFiles>();
    assert_eq!(transcode_files.len(), 1);
    assert_eq!(
        sorted(transcode_files[0].files.iter().map(|file| file.location.clone()).collect()),
        sorted(transcodes.iter().map(|transcode| transcode.location.clone()).collect())
    );
    for (song, transcode) in songs.iter().zip(&transcodes) {
        assert!(!exists(song).await?);
        assert!(Transcode::find(transcode.id.clone()).await?.is_none());
    }
    Ok(())
}

#[laravel::test]
async fn deleting_nothing_fires_nothing(_app: Application) -> laravel::Result<()> {
    let events = event::fake().only::<LibraryChanged>();
    let queue = queue::fake();

    song_service::delete_songs(&[db::Value::Text(Some("00000000-0000-0000-0000-000000000000".into()))]).await?;

    events.assert_not_dispatched::<LibraryChanged>();
    queue.assert_not_pushed::<DeleteSongFiles>();
    Ok(())
}

// ---- The files themselves

#[laravel::test]
async fn deleting_local_songs_deletes_their_files_and_transcodes(_app: Application) -> laravel::Result<()> {
    let directory = tempfile::TempDir::new()?;
    let song_file = directory.path().join("song.mp3");
    let transcode_file = directory.path().join("song.m4a");
    std::fs::write(&song_file, "audio")?;
    std::fs::write(&transcode_file, "transcode")?;
    // `BACKUP_ON_DELETE` is on by default, so the song file is moved aside to a `.bak`.
    let song = create!(Song::factory() { path: song_file.to_string_lossy() }).await?;
    create!(Transcode::factory() { song: &song, location: transcode_file.to_string_lossy() }).await?;

    // The test queue is `sync`, so both jobs run now, as PHP's Dispatcher runs them without a queue.
    song_service::delete_songs(&ids(&[&song])).await?;

    assert!(!exists(&song).await?);
    assert!(!song_file.exists());
    assert!(!transcode_file.exists());
    Ok(())
}

#[laravel::test]
async fn deleting_s3_songs_deletes_their_objects() {
    if std::net::TcpStream::connect("127.0.0.1:9000").is_err() {
        return;
    }

    let app = app::testing::configure()
        .with_envs([
            ("STORAGE_DRIVER", "s3"),
            ("AWS_ACCESS_KEY_ID", "koel"),
            ("AWS_SECRET_ACCESS_KEY", "koel-secret"),
            ("AWS_REGION", "us-east-1"),
            ("AWS_BUCKET", "koel"),
            ("AWS_ENDPOINT", "http://127.0.0.1:9000"),
            ("AWS_USE_PATH_STYLE_ENDPOINT", "true"),
            ("BACKUP_ON_DELETE", "false"),
        ])
        .create();
    plus(&app);

    app.scope(async || {
        let key = format!("rust-song-deletion-{}.mp3", <app::helpers::Ulid as TestableIdentifier>::generate());
        let disk = laravel::storage::disk("s3").unwrap();
        disk.put(&key, "audio").await.unwrap();
        let song = create!(Song::factory() {
            path: format!("s3://koel/{key}"),
            storage: SongStorageType::S3,
        })
        .await
        .unwrap();
        assert!(disk.exists(&key).await.unwrap());

        song_service::delete_songs(&ids(&[&song])).await.unwrap();

        assert!(!exists(&song).await.unwrap());
        assert!(!disk.exists(&key).await.unwrap());
    })
    .await;
}

// ---- LibraryManagerTest

#[laravel::test]
async fn hand_over_scanned_songs_and_their_artist_and_album_to_another_admin(_app: Application) -> laravel::Result<()> {
    let leaving_admin = user(Role::Admin).await?;
    let heir = user(Role::Admin).await?;
    let artist = create!(Artist::factory() { user: &leaving_admin }).await?;
    let album = create!(Album::factory() { user: &leaving_admin, artist: &artist }).await?;
    let scanned = create!(Song::factory() {
        owner_id: leaving_admin.id,
        artist: &artist,
        album: &album,
        path: "/music/Scanned.mp3",
    })
    .await?;
    let uploaded = create!(Song::factory() {
        owner_id: leaving_admin.id,
        path: "/music/__KOEL_UPLOADS_$1__/Uploaded.mp3",
    })
    .await?;
    // Another user's song on the leaving admin's album keeps the album (and its artist) in use.
    create!(Song::factory() { owner_id: heir.id, artist: &artist, album: &album, path: "/music/Other.mp3" }).await?;

    library_manager::hand_over_scanned_library_of_user(&leaving_admin, Edition::Community).await?;

    assert_eq!(Song::find_or_fail(scanned.id).await?.owner_id, Some(heir.id));
    assert_eq!(Artist::find_or_fail(artist.id).await?.user_id, Some(heir.id));
    assert_eq!(Album::find_or_fail(album.id).await?.user_id, Some(heir.id));
    assert_eq!(Song::find_or_fail(uploaded.id).await?.owner_id, Some(leaving_admin.id));
    Ok(())
}

#[laravel::test]
async fn nothing_is_handed_over_without_another_admin(_app: Application) -> laravel::Result<()> {
    let leaving_admin = user(Role::Admin).await?;
    user(Role::User).await?;
    let song = create!(Song::factory() { owner_id: leaving_admin.id, path: "/music/Scanned.mp3" }).await?;

    library_manager::hand_over_scanned_library_of_user(&leaving_admin, Edition::Community).await?;

    assert_eq!(Song::find_or_fail(song.id).await?.owner_id, Some(leaving_admin.id));
    Ok(())
}

// ---- KoelPlus LibraryManagerTest

#[laravel::test]
async fn merge_handed_over_songs_into_the_heirs_same_named_artist_and_album(_app: Application) -> laravel::Result<()> {
    let leaving_admin = user(Role::Admin).await?;
    let heir = user(Role::Admin).await?;
    let artist = create!(Artist::factory() { user: &leaving_admin, raw_name: "Portishead" }).await?;
    let album = create!(Album::factory() { user: &leaving_admin, artist: &artist, raw_name: "Dummy" }).await?;
    let heirs_artist = create!(Artist::factory() { user: &heir, raw_name: "Portishead" }).await?;
    let heirs_album = create!(Album::factory() { user: &heir, artist: &heirs_artist, raw_name: "Dummy" }).await?;
    let song = create!(Song::factory() {
        owner_id: leaving_admin.id,
        artist: &artist,
        album: &album,
        path: "/music/Roads.mp3",
    })
    .await?;

    library_manager::hand_over_scanned_library_of_user(&leaving_admin, Edition::Plus).await?;

    let song = Song::find_or_fail(song.id).await?;
    assert_eq!(song.artist_id, Some(heirs_artist.id));
    assert_eq!(song.album_id, Some(heirs_album.id));
    Ok(())
}
