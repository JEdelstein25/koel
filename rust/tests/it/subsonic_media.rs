//! Subsonic stream, download and getCoverArt: ports of tests/Feature/Subsonic/StreamTest,
//! DownloadTest, GetCoverArtTest and tests/Feature/KoelPlus/Subsonic/GetCoverArtTest.

use std::sync::Arc;

use app::enums::Edition;
use app::helpers::{TestableIdentifier, Ulid};
use app::models::{Album, Artist, Playlist, Song, Transcode, User};
use app::services::license::LicenseStatus;
use laravel::model::create;
use laravel::storage;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;

const BLANK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/songs/blank.mp3");
const COVER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/fixtures/cover.png");
const DEFAULT_COVER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../resources/assets/img/covers/default.png");

/// The body is these bytes (compared as lossy text, which is all a test response gives).
fn assert_body(response: &TestResponse, expected: &[u8]) {
    assert_eq!(response.text(), String::from_utf8_lossy(expected));
}

fn api_key(user: &User) -> &str {
    user.subsonic_api_key.as_deref().expect("new users get a key")
}

async fn get(app: &Application, endpoint: &str, user: &User, query: &str) -> TestResponse {
    app.get(format!("/rest/{endpoint}.view?apiKey={}&{query}", api_key(user)))
        .await
}

async fn song_of(user: &User, mime_type: &str) -> laravel::Result<Song> {
    create!(Song::factory() { path: BLANK, owner_id: user.id, mime_type: mime_type }).await
}

fn with_ffmpeg() -> Application {
    let artifacts = std::env::temp_dir().join(format!("koel-subsonic-stream-{}", Ulid::generate()));

    app::testing::configure()
        .with_env("ARTIFACTS_PATH", artifacts.to_str().unwrap())
        .create()
}

#[laravel::test]
async fn streams_audio_bytes(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = song_of(&user, "audio/mpeg").await?;

    let response = get(&app, "stream", &user, &format!("id={}", song.id)).await;

    response
        .assert_ok()
        .assert_header("content-type", "audio/mpeg")
        .assert_header("content-disposition", "inline; filename=blank.mp3");
    assert_body(&response, std::fs::read(BLANK)?.as_slice());
    Ok(())
}

#[laravel::test(app = with_ffmpeg)]
async fn max_bit_rate_triggers_transcoding(app: Application) -> laravel::Result<()> {
    if app::helpers::find_ffmpeg_path().is_none() {
        return Ok(());
    }
    let user = User::factory().create().await?;
    let song = song_of(&user, "audio/mpeg").await?;

    get(&app, "stream", &user, &format!("id={}&maxBitRate=64", song.id))
        .await
        .assert_ok()
        .assert_header("content-type", "audio/x-m4a");

    let transcode = Transcode::query().first().await?.expect("a transcode");
    assert_eq!(transcode.bit_rate, 64);
    Ok(())
}

#[laravel::test(app = with_ffmpeg)]
async fn raw_format_streams_the_original_of_a_transcoded_format_despite_max_bit_rate(
    app: Application,
) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = song_of(&user, "audio/x-ape").await?;

    let response = get(&app, "stream", &user, &format!("id={}&maxBitRate=128&format=raw", song.id)).await;

    response.assert_ok().assert_header("content-type", "audio/mpeg");
    assert_body(&response, std::fs::read(BLANK)?.as_slice());
    assert!(Transcode::query().first().await?.is_none());
    Ok(())
}

#[laravel::test]
async fn stream_unknown_id_returns_code_70(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    get(&app, "stream", &user, "f=json&id=does-not-exist")
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.status", "failed")
        .assert_json_path("subsonic-response.error.code", 70);
    Ok(())
}

#[laravel::test]
async fn stream_validates_its_parameters(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = song_of(&user, "audio/mpeg").await?;

    for query in [
        String::new(),
        format!("id={}&maxBitRate=-1", song.id),
        format!("id={}&maxBitRate=64.5", song.id),
        format!("id={}&maxBitRate=", song.id),
        format!("id={}&timeOffset=soon", song.id),
        format!("id={}&format[]=raw", song.id),
    ] {
        get(&app, "stream", &user, &format!("f=json&{query}"))
            .await
            .assert_json_path("subsonic-response.error.code", 10);
    }
    Ok(())
}

#[laravel::test]
async fn stream_a_song_whose_file_is_missing_returns_code_70(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { path: "/nonexistent/song.mp3", owner_id: user.id }).await?;

    get(&app, "stream", &user, &format!("f=json&id={}", song.id))
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.error.code", 70);
    Ok(())
}

#[laravel::test]
async fn download_serves_as_attachment(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = song_of(&user, "audio/mpeg").await?;

    let response = get(&app, "download", &user, &format!("id={}", song.id)).await;

    response.assert_ok();
    assert!(
        response
            .header("content-disposition")
            .is_some_and(|value| value.contains("attachment"))
    );
    assert_body(&response, std::fs::read(BLANK)?.as_slice());
    Ok(())
}

#[laravel::test]
async fn download_unknown_id_returns_code_70(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    get(&app, "download", &user, "f=json&id=does-not-exist")
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.error.code", 70);
    Ok(())
}

fn without_downloads() -> Application {
    app::testing::configure().with_env("ALLOW_DOWNLOAD", "false").create()
}

#[laravel::test(app = without_downloads)]
async fn download_refuses_when_downloads_are_turned_off(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = song_of(&user, "audio/mpeg").await?;

    get(&app, "download", &user, &format!("f=json&id={}", song.id))
        .await
        .assert_json_path("subsonic-response.error.code", 50);
    // Validation comes first.
    get(&app, "download", &user, "f=json")
        .await
        .assert_json_path("subsonic-response.error.code", 10);
    Ok(())
}

/// Stores tests/fixtures/cover.png on a faked images disk under `name`.
async fn stage_cover(name: &str) -> laravel::Result<Vec<u8>> {
    let disk = storage::fake("images")?;
    let png = std::fs::read(COVER)?;
    disk.put(name, png.clone()).await?;

    Ok(png)
}

#[laravel::test]
async fn returns_album_cover_bytes(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let png = stage_cover("sub_album_cover_test.png").await?;
    let album = create!(Album::factory() { cover: Some("sub_album_cover_test.png".to_owned()), user_id: user.id }).await?;

    let response = get(&app, "getCoverArt", &user, &format!("id={}", album.id)).await;

    response
        .assert_ok()
        .assert_header("content-type", "image/png")
        .assert_header("etag", "\"sub_album_cover_test.png\"");
    assert_body(&response, png.as_slice());
    Ok(())
}

#[laravel::test]
async fn answers_not_modified_when_the_client_has_the_same_cover(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    stage_cover("sub_album_cover_etag_test.png").await?;
    let album =
        create!(Album::factory() { cover: Some("sub_album_cover_etag_test.png".to_owned()), user_id: user.id }).await?;
    let url = format!("/rest/getCoverArt.view?apiKey={}&id={}", api_key(&user), album.id);

    let etag = app.get(&url).await.assert_ok().header("etag").expect("an ETag").to_owned();

    let response = app.get(&url).header("if-none-match", &etag).await;
    response.assert_status(304);
    assert!(response.text().is_empty());
    assert!(response.header("content-type").is_none());

    // Not on a POST, which isn't cacheable.
    app.post(&url).header("if-none-match", &etag).await.assert_ok();
    Ok(())
}

#[laravel::test]
async fn returns_artist_image_bytes(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let png = stage_cover("sub_artist_image_test.png").await?;
    let artist = create!(Artist::factory() { image: Some("sub_artist_image_test.png".to_owned()), user_id: user.id }).await?;

    let response = get(&app, "getCoverArt", &user, &format!("id={}", artist.id)).await;

    response.assert_ok();
    assert_body(&response, png.as_slice());
    Ok(())
}

#[laravel::test]
async fn returns_the_album_cover_for_an_artist_without_an_image(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let png = stage_cover("sub_artist_album_cover_test.png").await?;
    let artist = create!(Artist::factory() { image: Some(String::new()), user_id: user.id }).await?;
    create!(Album::factory() {
        artist_id: artist.id.clone(),
        cover: Some("sub_artist_album_cover_test.png".to_owned()),
        user_id: user.id,
    })
    .await?;

    let response = get(&app, "getCoverArt", &user, &format!("id={}", artist.id)).await;

    response.assert_ok();
    assert_body(&response, png.as_slice());
    Ok(())
}

#[laravel::test]
async fn cover_art_unknown_id_returns_code_70(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    get(&app, "getCoverArt", &user, "f=json&id=does-not-exist")
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.status", "failed")
        .assert_json_path("subsonic-response.error.code", 70)
        .assert_json_path("subsonic-response.error.message", "Cover art not found.");
    Ok(())
}

#[laravel::test]
async fn album_without_cover_or_with_a_missing_file_returns_the_default_placeholder(
    app: Application,
) -> laravel::Result<()> {
    storage::fake("images")?;
    let user = User::factory().create().await?;
    let placeholder = std::fs::read(DEFAULT_COVER)?;

    for cover in ["", "never-staged.png"] {
        let album = create!(Album::factory() { cover: Some(cover.to_owned()), user_id: user.id }).await?;

        let response = get(&app, "getCoverArt", &user, &format!("id={}", album.id)).await;

        response.assert_ok().assert_header("content-type", "image/png");
        // `response()->file()`: no disposition.
        assert!(response.header("content-disposition").is_none());
        assert_body(&response, placeholder.as_slice());
    }
    Ok(())
}

async fn playlist_of(owner: &User, cover: &str) -> laravel::Result<Playlist> {
    let playlist = Playlist::factory().owned_by(owner).create().await?;
    laravel::db::table("playlists")
        .filter(laravel::db::col("id").eq(playlist.id.to_string()))
        .update(laravel::db::values! { cover: cover })
        .await?;

    Ok(playlist)
}

#[laravel::test]
async fn returns_playlist_cover_bytes(app: Application) -> laravel::Result<()> {
    let png = stage_cover("sub_playlist_cover_test.png").await?;
    let owner = User::factory().create().await?;
    let playlist = playlist_of(&owner, "sub_playlist_cover_test.png").await?;

    let response = get(&app, "getCoverArt", &owner, &format!("id={}", playlist.id)).await;

    response.assert_ok();
    assert_body(&response, png.as_slice());
    Ok(())
}

#[laravel::test]
async fn refuses_the_cover_of_someone_elses_playlist(app: Application) -> laravel::Result<()> {
    stage_cover("sub_other_playlist_cover_test.png").await?;
    let playlist = playlist_of(&User::factory().create().await?, "sub_other_playlist_cover_test.png").await?;
    let user = User::factory().create().await?;

    get(&app, "getCoverArt", &user, &format!("f=json&id={}", playlist.id))
        .await
        .assert_json_path("subsonic-response.error.code", 50);
    Ok(())
}

#[laravel::test]
async fn other_users_cover_returns_code_70_with_plus(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    stage_cover("sub_plus_cover_test.png").await?;
    let owner = User::factory().create().await?;
    let requester = User::factory().create().await?;
    let album = create!(Album::factory() { cover: Some("sub_plus_cover_test.png".to_owned()), user_id: owner.id }).await?;

    get(&app, "getCoverArt", &requester, &format!("f=json&id={}", album.id))
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.status", "failed")
        .assert_json_path("subsonic-response.error.code", 70);
    Ok(())
}
