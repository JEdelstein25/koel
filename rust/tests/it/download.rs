//! `GET download/songs` and `getDownloadable`: tests/Feature/DownloadTest.php,
//! tests/Feature/KoelPlus/DownloadTest.php and
//! tests/Integration/KoelPlus/Services/DownloadServiceTest.php. PHP mocks the service in the
//! feature tests; here the songs are real files.

use std::path::Path;
use std::sync::Arc;

use app::enums::{Edition, SongStorageType};
use app::helpers::{TestableIdentifier, Ulid};
use app::media::storage::{RemoteDisk, SftpStorage};
use app::models::{Song, User};
use app::services::download_service;
use app::services::license::LicenseStatus;
use app::services::token_manager;
use laravel::model::create;
use laravel::testing::prelude::*;
use tempfile::TempDir;

const BLANK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/songs/blank.mp3");

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

async fn api_token(user: &User) -> String {
    token_manager::create_composite_token(user).await.unwrap().token
}

fn download_path(song: &Song) -> String {
    format!("/download/songs?songs[]={}", song.id)
}

#[laravel::test]
async fn non_logged_in_user_cannot_download(app: Application) -> laravel::Result<()> {
    let song = create!(Song::factory() { path: BLANK }).await?;

    app.get(download_path(&song)).await.assert_unauthorized();
    Ok(())
}

#[laravel::test]
async fn download_one_song(app: Application) -> laravel::Result<()> {
    let song = create!(Song::factory() { path: BLANK }).await?;
    let token = api_token(&User::factory().create().await?).await;
    let size = std::fs::metadata(BLANK)?.len().to_string();

    let response = app.get(format!("{}&api_token={token}", download_path(&song))).await;
    response
        .assert_ok()
        .assert_header("content-disposition", "attachment; filename=blank.mp3")
        .assert_header("content-type", "audio/mpeg")
        .assert_header("content-length", &size)
        .assert_header("accept-ranges", "bytes")
        .assert_header("cache-control", "public");
    assert_eq!(response.text(), String::from_utf8_lossy(&std::fs::read(BLANK)?));
    Ok(())
}

#[laravel::test]
async fn download_one_song_with_bearer_token(app: Application) -> laravel::Result<()> {
    let song = create!(Song::factory() { path: BLANK }).await?;
    let token = api_token(&User::factory().create().await?).await;

    app.get(download_path(&song)).token(&token).await.assert_ok();
    Ok(())
}

#[laravel::test]
async fn answer_not_found_when_the_song_cannot_be_served(app: Application) -> laravel::Result<()> {
    // Community doesn't support SFTP storage.
    let song = create!(Song::factory() { storage: SongStorageType::Sftp, path: "sftp://song.mp3" }).await?;
    let token = api_token(&User::factory().create().await?).await;

    assert_eq!(download_service::get_downloadable(&song).await?, None);
    app.get(format!("{}&api_token={token}", download_path(&song)))
        .await
        .assert_not_found();
    Ok(())
}

#[laravel::test]
async fn refuse_to_download_several_songs_at_once(app: Application) -> laravel::Result<()> {
    let first = create!(Song::factory() { path: BLANK }).await?;
    let second = create!(Song::factory() { path: BLANK }).await?;
    let token = api_token(&User::factory().create().await?).await;

    app.get(format!(
        "/download/songs?songs[]={}&songs[]={}&api_token={token}",
        first.id, second.id
    ))
    .header("accept", "application/json")
    .await
    .assert_status(422)
    .assert_json_path("errors.songs.0", json!("The songs must contain 1 items."));
    Ok(())
}

#[laravel::test]
async fn download_policy(app: Application) -> laravel::Result<()> {
    plus(&app);
    let owner = User::factory().create().await?;
    let token = api_token(&owner).await;
    let get = async |song: &Song| app.get(format!("{}&api_token={token}", download_path(song))).await;

    // Can't download a private song that doesn't belong to the user...
    let external_private = create!(Song::factory().private() { path: BLANK }).await?;
    get(&external_private).await.assert_forbidden();

    // ...but can download a public one...
    let external_public = create!(Song::factory().public() { path: BLANK }).await?;
    get(&external_public).await.assert_ok();

    // ...and a private song of their own.
    let own = create!(Song::factory().private() { owner: &owner, path: BLANK }).await?;
    get(&own).await.assert_ok();
    Ok(())
}

// DownloadServiceTest, on the orb's (and CI's) SFTP server.

#[laravel::test]
async fn serve_a_remote_disk_song_from_a_temporary_copy_named_after_the_original_file() {
    if std::net::TcpStream::connect(("127.0.0.1", 2022)).is_err() {
        eprintln!("skipped: nothing listens on 127.0.0.1:2022");
        return;
    }
    let artifacts = TempDir::new().unwrap();
    let app: Application = app::testing::configure()
        .with_env("ARTIFACTS_PATH", artifacts.path().to_string_lossy())
        .with_envs([
            ("SFTP_HOST", "127.0.0.1"),
            ("SFTP_PORT", "2022"),
            ("SFTP_USERNAME", "koel"),
            ("SFTP_PASSWORD", "koel-sftp"),
            ("SFTP_ROOT", "/"),
        ])
        .create();
    plus(&app);

    app.scope(async || {
        let key = format!("koel-tests/{}/01abc__01xyz__My Song.mp3", Ulid::generate());
        SftpStorage::new().disk().put(&key, b"audio".to_vec()).await.unwrap();
        let song = create!(Song::factory() { storage: SongStorageType::Sftp, path: format!("sftp://{key}") })
            .await
            .unwrap();

        let downloadable = download_service::get_downloadable(&song).await.unwrap().unwrap();
        assert!(downloadable.is_temporary_copy);
        assert!(Path::new(&downloadable.path).starts_with(artifacts.path()));

        let token = api_token(&User::factory().create().await.unwrap()).await;
        let response = app.get(format!("{}&api_token={token}", download_path(&song))).await;
        response
            .assert_ok()
            .assert_header("content-disposition", "attachment; filename=\"My Song.mp3\"");
        assert_eq!(response.text(), "audio");

        // Each download is a copy of its own, gone once it's sent.
        let copies = std::fs::read_dir(artifacts.path().join("tmp")).unwrap().count();
        assert_eq!(copies, 1, "only the copy getDownloadable made above is left");
        std::fs::remove_file(&downloadable.path).unwrap();
        SftpStorage::new().disk().delete(&key).await.unwrap();
    })
    .await;
}
