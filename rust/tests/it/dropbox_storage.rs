//! Dropbox song storage and its authorize route. Ports
//! tests/Integration/KoelPlus/Services/SongStorages/DropboxStorageTest.php and
//! tests/Feature/KoelPlus/AuthorizeDropboxTest.php. Dropbox's API is faked (PHP mocks the
//! filesystem; here the requests themselves are checked); live Dropbox stays unverified.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use app::enums::{Edition, SongStorageType};
use app::helpers::{TestableIdentifier, Ulid};
use app::media::storage::{self, CloudStorage, DROPBOX_ACCESS_TOKEN_CACHE_KEY, DropboxStorage, SongStorage, UploadReference};
use app::models::User;
use app::services::license::LicenseStatus;
use app::values::SongStorageMetadata;
use base64::Engine as _;
use laravel::Application;
use laravel::cache;
use laravel::http::client::{self, HttpFake, Request};
use laravel::prelude::*;
use laravel::testing::MakesHttpRequests;
use serde_json::{Value, json};
use tempfile::TempDir;

const TOKEN_URL: &str = "https://api.dropboxapi.com/oauth2/token";

fn full_mp3() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/songs/full.mp3")
}

/// A Plus application with the Dropbox settings of PHP's test.
fn app_in(directory: &TempDir) -> Application {
    let app = app::testing::configure()
        .with_env("ARTIFACTS_PATH", directory.path().join("artifacts").to_string_lossy())
        .with_env("STORAGE_DRIVER", "dropbox")
        .with_env("DROPBOX_APP_KEY", "dropbox-key")
        .with_env("DROPBOX_APP_SECRET", "dropbox-secret")
        .with_env("DROPBOX_REFRESH_TOKEN", "coca-cola")
        .create();
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);

    app
}

/// `mockDropboxRefreshAccessTokenCall`: the token endpoint answers `free-bird` for an hour, and
/// the API answers what `api` gives.
fn fake_dropbox(api: &[(&str, client::FakeResponse)]) -> HttpFake {
    let fake = api.iter().cloned().fold(
        client::fake().with(TOKEN_URL, client::response().json(json!({"access_token": "free-bird", "expires_in": 3600}))),
        |fake, (pattern, response)| fake.with(pattern, response),
    );

    fake.prevent_stray_requests()
}

fn api_arg(request: &Request) -> Value {
    serde_json::from_str(request.header("dropbox-api-arg").unwrap()).unwrap()
}

fn sent_to(fake: &HttpFake, url: &str) -> Vec<Request> {
    fake.sent().into_iter().filter(|request| request.url() == url).collect()
}

#[laravel::test]
async fn store_uploaded_file() {
    let directory = TempDir::new().unwrap();
    app_in(&directory)
        .scope(async || {
            let http = fake_dropbox(&[("https://content.dropboxapi.com/2/files/upload", client::response().json(json!({"name": "x"})))]);
            Ulid::freeze(Some("random"));
            let uploader = User::factory().create().await.unwrap();
            let path = app::helpers::artifact_path(Some("tmp/random/song.mp3"), true).unwrap();
            std::fs::copy(full_mp3(), &path).unwrap();

            let reference = storage::configured().unwrap().store_uploaded_file(&path, &uploader).await.unwrap();

            let key = format!("{}__random__song.mp3", uploader.public_id.clone().unwrap());
            assert_eq!(reference.location, format!("dropbox://{key}"));
            assert_eq!(reference.local_path, path);

            let [token] = sent_to(&http, TOKEN_URL).try_into().unwrap();
            let basic = base64::engine::general_purpose::STANDARD.encode("dropbox-key:dropbox-secret");
            assert_eq!(token.header("authorization"), Some(format!("Basic {basic}").as_str()));
            assert!(token.header("content-type").unwrap().starts_with("application/x-www-form-urlencoded"));
            assert_eq!(token.data(), json!({"refresh_token": "coca-cola", "grant_type": "refresh_token"}));

            let [upload] = sent_to(&http, "https://content.dropboxapi.com/2/files/upload").try_into().unwrap();
            assert_eq!(upload.method().as_str(), "POST");
            assert_eq!(upload.header("authorization"), Some("Bearer free-bird"));
            assert_eq!(upload.header("content-type"), Some("application/octet-stream"));
            assert_eq!(api_arg(&upload), json!({"path": format!("/{key}"), "mode": "overwrite", "autorename": false}));
            assert_eq!(upload.body(), std::fs::read(full_mp3()).unwrap());

            assert_eq!(cache::get::<String>(DROPBOX_ACCESS_TOKEN_CACHE_KEY).await.unwrap().as_deref(), Some("free-bird"));
        })
        .await;
}

#[laravel::test]
async fn undo_upload() {
    let directory = TempDir::new().unwrap();
    app_in(&directory)
        .scope(async || {
            let http = fake_dropbox(&[("https://api.dropboxapi.com/2/files/delete", client::response().json(json!({})))]);
            let local = app::helpers::artifact_path(Some("tmp/random/song.mp3"), true).unwrap();
            std::fs::write(&local, "audio").unwrap();

            DropboxStorage::new()
                .undo_upload(&UploadReference {
                    location: "dropbox://koel/song.mp3".into(),
                    local_path: local.clone(),
                    original_file_name: "song.mp3".into(),
                })
                .await
                .unwrap();

            assert!(!local.exists());
            let [delete] = sent_to(&http, "https://api.dropboxapi.com/2/files/delete").try_into().unwrap();
            assert_eq!(delete.header("authorization"), Some("Bearer free-bird"));
            assert_eq!(delete.json::<Value>().unwrap(), json!({"path": "/koel/song.mp3"}));
            assert!(sent_to(&http, "https://api.dropboxapi.com/2/files/copy_v2").is_empty(), "no backup");
        })
        .await;
}

#[laravel::test]
async fn the_access_token_is_cached() {
    let directory = TempDir::new().unwrap();
    app_in(&directory)
        .scope(async || {
            cache::put(DROPBOX_ACCESS_TOKEN_CACHE_KEY, "cached-token", 1.hours()).await.unwrap();
            let http = client::fake()
                .with("https://api.dropboxapi.com/2/files/get_metadata", client::response().json(json!({"size": 1})))
                .prevent_stray_requests();

            let service = DropboxStorage::new();
            service.file_size("a.mp3").await.unwrap();
            service.file_size("b.mp3").await.unwrap();

            assert!(sent_to(&http, TOKEN_URL).is_empty());
            http.assert_sent_count(2);
            http.assert_sent(|request| request.header("authorization") == Some("Bearer cached-token"));
            assert_eq!(cache::get::<String>(DROPBOX_ACCESS_TOKEN_CACHE_KEY).await.unwrap().as_deref(), Some("cached-token"));
        })
        .await;
}

#[laravel::test]
async fn a_new_access_token_is_cached_for_its_lifetime_less_a_minute() {
    let directory = TempDir::new().unwrap();
    let app = app_in(&directory);
    app.scope(async || {
        let http = client::fake()
            .with(TOKEN_URL, client::response().json(json!({"access_token": "short-lived", "expires_in": 61})))
            .with("https://api.dropboxapi.com/2/*", client::response().json(json!({"size": 1})))
            .prevent_stray_requests();

        DropboxStorage::new().file_size("a.mp3").await.unwrap();
        assert_eq!(cache::get::<String>(DROPBOX_ACCESS_TOKEN_CACHE_KEY).await.unwrap().as_deref(), Some("short-lived"));

        app.travel(2.seconds());
        assert_eq!(cache::get::<String>(DROPBOX_ACCESS_TOKEN_CACHE_KEY).await.unwrap(), None, "kept for 1 second");
        DropboxStorage::new().file_size("a.mp3").await.unwrap();
        assert_eq!(sent_to(&http, TOKEN_URL).len(), 2);
    })
    .await;
}

#[laravel::test]
async fn get_song_presigned_url() {
    let directory = TempDir::new().unwrap();
    app_in(&directory)
        .scope(async || {
            let http = fake_dropbox(&[(
                "https://api.dropboxapi.com/2/files/get_temporary_link",
                client::response().json(json!({"link": "https://dropbox.com/song.mp3?token=123", "metadata": {}})),
            )]);
            let metadata = SongStorageMetadata::from_location(SongStorageType::Dropbox, "dropbox://song.mp3");

            let url = storage::make_cloud(SongStorageType::Dropbox).unwrap().presigned_url(metadata.path()).await.unwrap();

            assert_eq!(url, "https://dropbox.com/song.mp3?token=123");
            http.assert_sent(|request| request.json::<Value>().ok() == Some(json!({"path": "/song.mp3"})));
        })
        .await;
}

#[laravel::test]
async fn get_file_size() {
    let directory = TempDir::new().unwrap();
    app_in(&directory)
        .scope(async || {
            let http = fake_dropbox(&[("https://api.dropboxapi.com/2/files/get_metadata", client::response().json(json!({".tag": "file", "size": 1234})))]);

            assert_eq!(DropboxStorage::new().file_size("song.mp3").await.unwrap(), Some(1234));
            http.assert_sent(|request| request.json::<Value>().ok() == Some(json!({"path": "/song.mp3"})));
        })
        .await;
}

#[laravel::test]
async fn a_missing_file_has_no_size_and_other_failures_fail() {
    let directory = TempDir::new().unwrap();
    app_in(&directory)
        .scope(async || {
            let not_found = json!({"error_summary": "path/not_found/..", "error": {".tag": "path"}});
            let _http = fake_dropbox(&[("https://api.dropboxapi.com/2/files/get_metadata", client::response().status(409).json(not_found))]);
            assert_eq!(DropboxStorage::new().file_size("missing.mp3").await.unwrap(), None);
        })
        .await;

    app_in(&directory)
        .scope(async || {
            let _http = fake_dropbox(&[("https://api.dropboxapi.com/2/files/get_metadata", client::response().status(500))]);
            assert!(DropboxStorage::new().file_size("song.mp3").await.is_err());
        })
        .await;
}

#[laravel::test]
async fn deletes_with_a_backup_copy_first() {
    let directory = TempDir::new().unwrap();
    app_in(&directory)
        .scope(async || {
            let http = fake_dropbox(&[
                ("https://api.dropboxapi.com/2/files/copy_v2", client::response().status(409).json(json!({"error_summary": "to/conflict/"}))),
                ("https://api.dropboxapi.com/2/files/delete", client::response().json(json!({}))),
            ]);

            // A failed backup is logged and the file deleted anyway.
            storage::make(SongStorageType::Dropbox).unwrap().delete("koel/sóng.mp3", true).await.unwrap();

            let [copy] = sent_to(&http, "https://api.dropboxapi.com/2/files/copy_v2").try_into().unwrap();
            assert_eq!(copy.json::<Value>().unwrap(), json!({"from_path": "/koel/sóng.mp3", "to_path": "/backup/koel/sóng.mp3.bak"}));
            let [delete] = sent_to(&http, "https://api.dropboxapi.com/2/files/delete").try_into().unwrap();
            assert_eq!(delete.json::<Value>().unwrap(), json!({"path": "/koel/sóng.mp3"}));
        })
        .await;
}

#[laravel::test]
async fn a_refused_delete_fails() {
    let directory = TempDir::new().unwrap();
    app_in(&directory)
        .scope(async || {
            let _http = fake_dropbox(&[("https://api.dropboxapi.com/2/files/delete", client::response().status(409).json(json!({"error_summary": "path_lookup/not_found/"})))]);

            let error = DropboxStorage::new().delete("gone.mp3", false).await.unwrap_err();
            assert!(error.is::<storage::DropboxBadRequest>());
            assert!(error.to_string().contains("path_lookup/not_found/"));
        })
        .await;
}

#[laravel::test]
async fn copies_to_local_through_a_temporary_link() {
    let directory = TempDir::new().unwrap();
    app_in(&directory)
        .scope(async || {
            let _http = fake_dropbox(&[
                ("https://api.dropboxapi.com/2/files/get_temporary_link", client::response().json(json!({"link": "https://dl.dropboxusercontent.com/apitl/1/abc"}))),
                ("https://dl.dropboxusercontent.com/apitl/1/abc", client::response().body("fake mp3 content")),
            ]);

            let local = DropboxStorage::new().local_path("dropbox://music/song.mp3").await.unwrap();

            assert_eq!(std::fs::read(&local).unwrap(), b"fake mp3 content");
            assert!(local.to_string_lossy().ends_with("_song.mp3"));
        })
        .await;
}

#[laravel::test]
async fn api_arguments_escape_characters_outside_ascii() {
    let directory = TempDir::new().unwrap();
    app_in(&directory)
        .scope(async || {
            let http = fake_dropbox(&[("https://content.dropboxapi.com/2/files/upload", client::response().json(json!({})))]);
            let local = app::helpers::artifact_path(Some("tmp/song.mp3"), true).unwrap();
            std::fs::write(&local, "audio").unwrap();

            DropboxStorage::new().upload_to_storage("Sigur Rós/Ágætis 🎵.mp3", &local).await.unwrap();

            let [upload] = sent_to(&http, "https://content.dropboxapi.com/2/files/upload").try_into().unwrap();
            let header = upload.header("dropbox-api-arg").unwrap();
            assert!(header.is_ascii(), "{header}");
            assert!(header.contains(r"Sigur R\u00f3s/\u00c1g\u00e6tis \ud83c\udfb5.mp3"), "{header}");
            assert_eq!(api_arg(&upload)["path"], "/Sigur Rós/Ágætis 🎵.mp3");
        })
        .await;
}

#[laravel::test]
async fn test_setup_writes_and_deletes_a_file() {
    let directory = TempDir::new().unwrap();
    app_in(&directory)
        .scope(async || {
            let http = fake_dropbox(&[
                ("https://content.dropboxapi.com/2/files/upload", client::response().json(json!({}))),
                ("https://api.dropboxapi.com/2/files/delete", client::response().json(json!({}))),
            ]);

            DropboxStorage::new().test_setup().await.unwrap();

            let [upload] = sent_to(&http, "https://content.dropboxapi.com/2/files/upload").try_into().unwrap();
            assert_eq!(api_arg(&upload)["path"], "/test.txt");
            assert_eq!(upload.body(), b"Koel test file.");
            let [delete] = sent_to(&http, "https://api.dropboxapi.com/2/files/delete").try_into().unwrap();
            assert_eq!(delete.json::<Value>().unwrap(), json!({"path": "/test.txt"}));
        })
        .await;
}

// AuthorizeDropboxTest

#[laravel::test]
async fn authorize(app: Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);

    app.get("/dropbox/authorize/foo").await.assert_redirect_to(
        "https://www.dropbox.com/oauth2/authorize?client_id=foo&response_type=code&token_access_type=offline",
    );
}

#[laravel::test]
async fn authorize_needs_plus(app: Application) {
    app.swap_as(Arc::new(Edition::Community) as Arc<dyn LicenseStatus>);

    app.get("/dropbox/authorize/foo").await.assert_not_found();
}
