//! Song storage. Ports tests/Integration/Services/SongStorages/LocalStorageTest.php,
//! tests/Integration/KoelPlus/Services/SongStorages/S3CompatibleStorageTest.php,
//! tests/Unit/Services/SongStorages/{SongStorage,SongStorageFactory,CloudStorageFactory,
//! S3UploadUrlSigner,S3LambdaStorage}Test.php and tests/Unit/Jobs/DeleteSongFilesJobTest.php.
//! Against the orb's S3 server (versitygw on port 9000) it also checks that a presigned upload
//! accepts only the signed size and never overwrites, and that S3 storage round-trips a file; where
//! PHP is present, that Rust presigns the same URL PHP does.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use app::enums::{Edition, SongStorageType};
use app::helpers::{TestableIdentifier, Ulid};
use app::jobs::DeleteSongFiles;
use app::media::storage::{
    self, CloudStorage, IssuesPresignedUploadUrls, LambdaCover, LambdaSongEntry, LocalStorage, S3CompatibleStorage,
    S3LambdaStorage, S3UploadUrlSigner, SongFileInfo, SongStorage, StorageError, UploadReference,
};
use app::models::{Album, Artist, Setting, Song, User};
use app::repositories::users;
use app::services::license::LicenseStatus;
use laravel::Application;
use laravel::http::client;
use laravel::model::create;
use laravel::prelude::*;
use laravel::storage as disks;
use laravel::time::Timestamp;
use tempfile::TempDir;

const S3_ENV: [(&str, &str); 6] = [
    ("AWS_ACCESS_KEY_ID", "koel"),
    ("AWS_SECRET_ACCESS_KEY", "koel-secret"),
    ("AWS_REGION", "us-east-1"),
    ("AWS_BUCKET", "koel"),
    ("AWS_ENDPOINT", "http://127.0.0.1:9000"),
    ("AWS_USE_PATH_STYLE_ENDPOINT", "true"),
];

/// tests/songs/full.mp3.
fn full_mp3() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/songs/full.mp3")
}

/// An application with its own artifacts directory, plus the S3 settings.
fn app_in(directory: &TempDir, envs: &[(&str, &str)]) -> Application {
    app::testing::configure()
        .with_env("ARTIFACTS_PATH", directory.path().join("artifacts").to_string_lossy())
        .with_envs(S3_ENV)
        .with_envs(envs.iter().copied())
        .create()
}

/// A copy of full.mp3 at `<artifacts>/tmp/random/full.mp3`, as the PHP tests make.
fn uploaded_file() -> PathBuf {
    let path = app::helpers::artifact_path(Some("tmp/random/full.mp3"), true).unwrap();
    std::fs::copy(full_mp3(), &path).unwrap();

    path
}

fn storage_error(error: &laravel::Error) -> Option<StorageError> {
    error.downcast_ref::<StorageError>().cloned()
}

fn s3_server_runs() -> bool {
    std::net::TcpStream::connect("127.0.0.1:9000").is_ok()
}

// SongStorageTest

#[test]
fn original_file_names_lose_the_storage_key_prefix() {
    for (location, name) in [
        ("s3://koel/01abc__01xyz__My Song.mp3", "My Song.mp3"),
        ("sftp://01abc__01xyz__My__Song.mp3", "My__Song.mp3"),
        ("/media/__KOEL_UPLOADS_$1__/My Song.mp3", "My Song.mp3"),
        ("/media/My__Song.mp3", "My__Song.mp3"),
        // `(?=.)`: a prefix with nothing after it stays.
        ("/media/01abc__01xyz__", "01abc__01xyz__"),
        ("C:\\media\\01abc__01xyz__Win.mp3", "Win.mp3"),
    ] {
        assert_eq!(storage::original_file_name(location), name, "{location}");
    }
}

// SongStorageFactoryTest and CloudStorageFactoryTest

#[laravel::test]
async fn the_factory_makes_the_storage_a_song_names(_app: Application) {
    for storage_type in [
        SongStorageType::Local,
        SongStorageType::S3,
        SongStorageType::S3Lambda,
        SongStorageType::Sftp,
        SongStorageType::WebDav,
        SongStorageType::Dropbox,
    ] {
        assert_eq!(storage::make(storage_type).unwrap().storage_type(), storage_type);
    }
}

#[laravel::test]
async fn the_cloud_factory_makes_only_cloud_storages(_app: Application) {
    for storage_type in [SongStorageType::S3Lambda, SongStorageType::S3, SongStorageType::Dropbox] {
        assert_eq!(storage::make_cloud(storage_type).unwrap().storage_type(), storage_type);
    }

    for storage_type in [SongStorageType::Sftp, SongStorageType::WebDav, SongStorageType::Local] {
        let error = storage::make_cloud(storage_type).err().unwrap();
        assert_eq!(storage_error(&error), Some(StorageError::NonCloudStorage(storage_type)));
        assert_eq!(error.to_string(), format!("Not a cloud storage type: {}.", storage_type.value()));
    }
}

#[laravel::test]
async fn storage_driver_picks_the_configured_storage() {
    for (driver, expected) in [
        ("local", SongStorageType::Local),
        ("", SongStorageType::Local),
        ("nonsense", SongStorageType::Local),
        ("s3", SongStorageType::S3),
        ("sftp", SongStorageType::Sftp),
        ("webdav", SongStorageType::WebDav),
        ("dropbox", SongStorageType::Dropbox),
    ] {
        let app = app::testing::configure().with_env("STORAGE_DRIVER", driver).create();
        app.scope(async || assert_eq!(storage::configured_type(), expected, "{driver}"))
            .await;
    }
}

#[laravel::test]
async fn drivers_other_than_local_and_lambda_need_plus(app: Application) {
    app.swap_as(Arc::new(Edition::Community) as Arc<dyn LicenseStatus>);

    storage::make(SongStorageType::Local).unwrap().assert_supported().await.unwrap();
    storage::make(SongStorageType::S3Lambda).unwrap().assert_supported().await.unwrap();
    for storage_type in [SongStorageType::S3, SongStorageType::Sftp, SongStorageType::WebDav, SongStorageType::Dropbox] {
        let error = storage::make(storage_type).unwrap().assert_supported().await.unwrap_err();
        assert_eq!(storage_error(&error), Some(StorageError::PlusRequired));
        assert_eq!(error.to_string(), "The storage driver is only supported in Koel Plus.");
    }

    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    for storage_type in [SongStorageType::S3, SongStorageType::Sftp, SongStorageType::WebDav, SongStorageType::Dropbox] {
        storage::make(storage_type).unwrap().assert_supported().await.unwrap();
    }
}

#[laravel::test]
async fn song_file_infos_hold_the_path_within_the_storage(_app: Application) {
    assert_eq!(
        SongFileInfo::from_location("s3://koel/a/b.mp3", SongStorageType::S3).location,
        "a/b.mp3"
    );
    assert_eq!(
        SongFileInfo::from_location("/media/a.mp3", SongStorageType::Local).location,
        "/media/a.mp3"
    );

    let song = create!(Song::factory() { path: "sftp://music/c.mp3", storage: SongStorageType::Sftp })
        .await
        .unwrap();
    assert_eq!(
        SongFileInfo::from_song(&song),
        SongFileInfo::new("music/c.mp3", SongStorageType::Sftp)
    );
}

// LocalStorageTest

#[laravel::test]
async fn storing_an_upload_without_a_media_path_fails() {
    let directory = TempDir::new().unwrap();
    app_in(&directory, &[])
        .scope(async || {
            Setting::set("media_path", "", None).await.unwrap();
            let user = User::factory().create().await.unwrap();

            let error = LocalStorage
                .store_uploaded_file(&uploaded_file(), &user)
                .await
                .unwrap_err();

            assert_eq!(storage_error(&error), Some(StorageError::MediaPathNotSet));
        })
        .await;
}

#[laravel::test]
async fn uploads_go_to_the_uploaders_directory_in_the_media_path() {
    let directory = TempDir::new().unwrap();
    app_in(&directory, &[])
        .scope(async || {
            let media = directory.path().join("media");
            Setting::set("media_path", media.to_string_lossy(), None).await.unwrap();
            let user = User::factory().create().await.unwrap();

            let reference = LocalStorage
                .store_uploaded_file(&uploaded_file(), &user)
                .await
                .unwrap();

            let expected = format!("{}/__KOEL_UPLOADS_${}__/full.mp3", media.display(), user.id);
            assert_eq!(reference.location, expected);
            assert_eq!(reference.local_path, PathBuf::from(&expected));
            assert_eq!(reference.original_file_name, "full.mp3");
            assert!(Path::new(&expected).is_file());
            assert!(!uploaded_file_existed_after_move());

            // A second file of the same name keeps its name behind a 6-character hash.
            let second = LocalStorage
                .store_uploaded_file(&uploaded_file(), &user)
                .await
                .unwrap();
            let name = Path::new(&second.location).file_name().unwrap().to_string_lossy().into_owned();
            assert_ne!(second.location, reference.location);
            assert_eq!(name.len(), "abcdef_full.mp3".len(), "{name}");
            assert!(name.ends_with("_full.mp3"), "{name}");
            assert!(name[..6].bytes().all(|byte| byte.is_ascii_hexdigit()), "{name}");

            LocalStorage.undo_upload(&second).await.unwrap();
            assert!(!Path::new(&second.location).exists());
        })
        .await;
}

/// The upload is moved, not copied.
fn uploaded_file_existed_after_move() -> bool {
    app::helpers::artifact_path(Some("tmp/random/full.mp3"), false).unwrap().exists()
}

#[laravel::test]
async fn local_file_sizes(_app: Application) {
    let path = full_mp3();
    assert_eq!(
        LocalStorage.file_size(&path.to_string_lossy()).await.unwrap(),
        Some(std::fs::metadata(&path).unwrap().len())
    );
    assert_eq!(
        LocalStorage.file_size(&full_mp3().with_file_name("missing.mp3").to_string_lossy()).await.unwrap(),
        None
    );
    // A directory has no file size.
    assert_eq!(LocalStorage.file_size(env!("CARGO_MANIFEST_DIR")).await.unwrap(), None);
}

#[laravel::test]
async fn local_deletes_back_up_or_remove_the_file(_app: Application) {
    let directory = TempDir::new().unwrap();
    let song = directory.path().join("song.mp3");
    let location = song.to_string_lossy().into_owned();

    std::fs::write(&song, "audio").unwrap();
    LocalStorage.delete(&location, true).await.unwrap();
    assert!(!song.exists());
    assert_eq!(std::fs::read(format!("{location}.bak")).unwrap(), b"audio");

    std::fs::write(&song, "audio").unwrap();
    LocalStorage.delete(&location, false).await.unwrap();
    assert!(!song.exists());

    let error = LocalStorage.delete(&location, false).await.unwrap_err();
    assert_eq!(error.to_string(), format!("Failed to delete song file: {location}"));
    let error = LocalStorage.delete(&location, true).await.unwrap_err();
    assert_eq!(error.to_string(), format!("Failed to back up song file: {location}"));
}

#[laravel::test]
async fn local_setup_needs_a_readable_and_writable_media_path(_app: Application) {
    let directory = TempDir::new().unwrap();
    let media = directory.path().to_string_lossy().into_owned();

    Setting::set("media_path", &media, None).await.unwrap();
    LocalStorage.test_setup().await.unwrap();
    assert_eq!(std::fs::read_dir(&media).unwrap().count(), 0, "the write check cleans up");

    let missing = format!("{media}/missing");
    Setting::set("media_path", &missing, None).await.unwrap();
    let error = LocalStorage.test_setup().await.unwrap_err();
    assert_eq!(error.to_string(), format!("The media path {missing} is not readable or writable."));
}

// S3CompatibleStorageTest, on a fake `s3` disk.

/// Runs `test` with a fake `s3` disk, the `koel` bucket and Plus.
async fn with_fake_s3<F>(test: F)
where
    F: AsyncFnOnce(disks::FakeDisk, S3CompatibleStorage),
{
    let directory = TempDir::new().unwrap();
    let app = app_in(&directory, &[]);
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);

    app.scope(async || {
        let disk = disks::fake("s3").unwrap();
        test(disk, S3CompatibleStorage::new()).await;
    })
    .await;
}

#[laravel::test]
async fn s3_stores_an_upload_under_its_storage_key() {
    with_fake_s3(async |disk, service| {
        Ulid::freeze(Some("random"));
        let user = User::factory().create().await.unwrap();
        let path = uploaded_file();

        let reference = service.store_uploaded_file(&path, &user).await.unwrap();

        let key = format!("{}__random__full.mp3", user.public_id.clone().unwrap());
        assert_eq!(reference.location, format!("s3://koel/{key}"));
        assert_eq!(reference.local_path, path);
        disk.assert_contents(&key, std::fs::read(full_mp3()).unwrap()).await;
    })
    .await;
}

#[laravel::test]
async fn s3_undoes_an_upload() {
    with_fake_s3(async |disk, service| {
        disk.put("123__random__song.mp3", "fake content").await.unwrap();
        let local = uploaded_file();

        service
            .undo_upload(&UploadReference {
                location: "s3://koel/123__random__song.mp3".into(),
                local_path: local.clone(),
                original_file_name: "song.mp3".into(),
            })
            .await
            .unwrap();

        disk.assert_missing("123__random__song.mp3").await;
        assert!(!local.exists());
    })
    .await;
}

#[laravel::test]
async fn s3_copies_a_song_to_a_temporary_local_path() {
    with_fake_s3(async |disk, service| {
        Ulid::freeze(Some("random"));
        disk.put("123__random__song.mp3", "fake content").await.unwrap();

        let local = service.local_path("s3://koel/123__random__song.mp3").await.unwrap();

        assert_eq!(
            local,
            app::helpers::artifact_path(Some("tmp/random_123__random__song.mp3"), false).unwrap()
        );
        assert_eq!(std::fs::read(&local).unwrap(), b"fake content");
    })
    .await;
}

#[laravel::test]
async fn s3_deletes_with_and_without_a_backup() {
    with_fake_s3(async |disk, service| {
        disk.put("full.mp3", "fake content").await.unwrap();
        service.delete("full.mp3", false).await.unwrap();
        disk.assert_missing("full.mp3").await;
        disk.assert_missing("backup/full.mp3.bak").await;

        disk.put("full.mp3", "fake content").await.unwrap();
        service.delete("full.mp3", true).await.unwrap();
        disk.assert_missing("full.mp3").await;
        disk.assert_contents("backup/full.mp3.bak", "fake content").await;
    })
    .await;
}

#[laravel::test]
async fn s3_presigns_uploads_under_pending() {
    with_fake_s3(async |_, service| {
        Ulid::freeze(Some("random"));
        let user = User::factory().create().await.unwrap();
        let public_id = user.public_id.clone().unwrap();

        let presigned = service.presign_upload("full.mp3", 1234, &user).await.unwrap();

        assert_eq!(presigned.key, format!("pending/{public_id}__random__full.mp3"));
        assert!(presigned.expires_at > laravel::now().timestamp());

        // Any path in the uploaded name is dropped.
        assert_eq!(
            service.presign_upload("../../etc/passwd.mp3", 1234, &user).await.unwrap().key,
            format!("pending/{public_id}__random__passwd.mp3")
        );
        assert_eq!(
            service.presign_upload("..\\..\\windows\\song.mp3", 1234, &user).await.unwrap().key,
            format!("pending/{public_id}__random__song.mp3")
        );
    })
    .await;
}

#[laravel::test]
async fn only_the_uploader_owns_their_pending_key() {
    with_fake_s3(async |_, service| {
        let user = User::factory().create().await.unwrap();
        let someone_else = User::factory().create().await.unwrap();
        let mine = user.public_id.clone().unwrap();
        let theirs = someone_else.public_id.clone().unwrap();

        assert!(service.owns_upload_key(&format!("pending/{mine}__random__full.mp3"), &user));
        assert!(!service.owns_upload_key(&format!("pending/{theirs}__random__full.mp3"), &user));
        // Outside the pending prefix it's not an upload.
        assert!(!service.owns_upload_key(&format!("{mine}__random__full.mp3"), &user));
        // A key that climbs out of its prefix isn't ours; a dot in the name is no traversal.
        assert!(!service.owns_upload_key(&format!("pending/{mine}__random__../../secret.mp3"), &user));
        assert!(!service.owns_upload_key(&format!("pending/{mine}__random__..\\secret.mp3"), &user));
        assert!(service.owns_upload_key(&format!("pending/{mine}__random__mix..live.mp3"), &user));

        // Every key it presigns can be completed.
        for name in ["../../etc/passwd.mp3", "..\\..\\song.mp3", "mix..live.mp3", "ordinary.mp3"] {
            let key = service.presign_upload(name, 1234, &user).await.unwrap().key;
            assert!(service.owns_upload_key(&key, &user), "rejected its own key for {name}");
        }
    })
    .await;
}

#[laravel::test]
async fn s3_moves_a_completed_upload_out_of_pending() {
    with_fake_s3(async |disk, service| {
        disk.put("pending/123__random__song.mp3", "fake content").await.unwrap();
        assert_eq!(service.size_of_upload("pending/123__random__song.mp3").await.unwrap(), 12);

        service.move_upload_out_of_pending("pending/123__random__song.mp3").await.unwrap();

        disk.assert_missing("pending/123__random__song.mp3").await;
        disk.assert_exists("123__random__song.mp3").await;

        let error = service
            .move_upload_out_of_pending("pending/123__random__missing.mp3")
            .await
            .unwrap_err();
        assert_eq!(
            storage_error(&error),
            Some(StorageError::UploadFailed("The uploaded file could not be stored.".into()))
        );
    })
    .await;
}

#[laravel::test]
async fn s3_locations_from_keys_and_presigned_urls_and_sizes() {
    with_fake_s3(async |disk, service| {
        assert_eq!(service.location_from_key("pending/1__random__full.mp3"), "s3://koel/1__random__full.mp3");

        let user = User::factory().create().await.unwrap();
        let reference = service.store_uploaded_file(&uploaded_file(), &user).await.unwrap();
        let key = reference.location.strip_prefix("s3://koel/").unwrap();
        assert!(service.presigned_url(key).await.unwrap().contains(key));

        disk.put("song.mp3", "fake content").await.unwrap();
        assert_eq!(service.file_size("song.mp3").await.unwrap(), Some(12));
        assert_eq!(service.file_size("missing.mp3").await.unwrap(), None);
    })
    .await;
}

// S3UploadUrlSignerTest

fn test_signer() -> S3UploadUrlSigner {
    let disk = laravel::config::filesystems::S3Disk::new("koel", "us-east-1")
        .credentials("test-key", "test-secret")
        .endpoint("https://storage.example.com")
        .path_style();

    S3UploadUrlSigner::for_disk(disk)
}

fn query(url: &str) -> Vec<(String, String)> {
    url::Url::parse(url)
        .unwrap()
        .query_pairs()
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect()
}

fn query_value(url: &str, name: &str) -> String {
    query(url).into_iter().find(|(key, _)| key == name).unwrap().1
}

#[laravel::test]
async fn signs_the_declared_size_and_no_overwrite_into_the_url() {
    let now = Timestamp::now();
    let expires_at = now + 1.hours();

    let presigned = test_signer().sign_at("1__random__song.mp3", 1234, expires_at, now).await.unwrap();

    assert_eq!(
        presigned.url.split('?').next().unwrap(),
        "https://storage.example.com/koel/1__random__song.mp3"
    );
    assert_eq!(query_value(&presigned.url, "X-Amz-SignedHeaders"), "content-length;host;if-none-match");
    assert_eq!(query_value(&presigned.url, "X-Amz-Expires"), "3600");
    assert_eq!(presigned.headers, vec![("If-None-Match".to_owned(), "*".to_owned())]);
    assert_eq!(presigned.key, "1__random__song.mp3");
    assert_eq!(presigned.expires_at, expires_at);
}

#[laravel::test]
async fn different_sizes_get_different_signatures() {
    let now = Timestamp::now();
    let signer = test_signer();

    let small = signer.sign_at("1__random__song.mp3", 1234, now + 1.hours(), now).await.unwrap();
    let large = signer.sign_at("1__random__song.mp3", 5678, now + 1.hours(), now).await.unwrap();

    assert_ne!(query_value(&small.url, "X-Amz-Signature"), query_value(&large.url, "X-Amz-Signature"));
}

#[laravel::test]
async fn presigned_uploads_render_like_php() {
    let expires_at: Timestamp = "2026-12-02T13:56:13Z".parse().unwrap();
    let presigned = test_signer().sign_at("k", 1, expires_at, expires_at - 1.hours()).await.unwrap();

    assert_eq!(
        presigned.to_json()["expires_at"],
        serde_json::json!("2026-12-02T13:56:13+00:00")
    );
    assert_eq!(presigned.to_json()["headers"], serde_json::json!({ "If-None-Match": "*" }));
}

/// PHP's signer and Rust's, at the time PHP signed, produce the same URL byte for byte: same
/// encoding, parameters, order and signature, with and without a session token (which PHP's disk
/// takes as `token`, as temporary credentials from a role carry).
#[laravel::test]
async fn rust_presigns_the_url_php_presigns() {
    let Some(legacy) = app::testing::legacy_php() else {
        return;
    };

    for (endpoint, path_style, key, token) in [
        ("http://127.0.0.1:9000", "true", "pending/a b__x__ü&+~.mp3", None),
        ("https://objects.example.com", "false", "pending/01abc__01xyz__song.mp3", None),
        ("https://objects.example.com", "false", "pending/01abc__01xyz__song.mp3", Some("IQoJb3JpZ2luX2Vj/+=token")),
        ("http://127.0.0.1:9000", "true", "pending/a b__x__ü&+~.mp3", Some("FwoGZXIvYXdzEJr//////////wEaD")),
    ] {
        let set_token = token.map_or_else(String::new, |token| {
            format!("config(['filesystems.disks.s3.token' => {token:?}]); ")
        });
        let output = std::process::Command::new("php")
            .current_dir(&legacy)
            .envs([
                ("AWS_ACCESS_KEY_ID", "koel"),
                ("AWS_SECRET_ACCESS_KEY", "koel-secret"),
                ("AWS_REGION", "eu-west-2"),
                ("AWS_BUCKET", "koel"),
                ("AWS_ENDPOINT", endpoint),
                ("AWS_USE_PATH_STYLE_ENDPOINT", path_style),
            ])
            .args([
                "artisan",
                "tinker",
                &format!(
                    "--execute={set_token}echo app(App\\Services\\SongStorages\\S3UploadUrlSigner::class)->sign({key:?}, 4321, now()->addHour())->url, PHP_EOL, app(App\\Services\\SongStorages\\S3CompatibleStorage::class)->getPresignedUrl({key:?});"
                ),
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        let (php_url, php_download_url) = stdout.trim().split_once('\n').unwrap_or((stdout.trim(), ""));
        assert!(
            php_url.starts_with("http") && php_download_url.starts_with("http"),
            "PHP printed {stdout:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // When PHP signed a URL, and how long it lasts.
        let signed = |url: &str| {
            let date = query_value(url, "X-Amz-Date");
            let now: Timestamp = format!(
                "{}-{}-{}T{}:{}:{}Z",
                &date[0..4],
                &date[4..6],
                &date[6..8],
                &date[9..11],
                &date[11..13],
                &date[13..15]
            )
            .parse()
            .unwrap();
            let expires: i64 = query_value(url, "X-Amz-Expires").parse().unwrap();
            (now, expires)
        };
        let (now, expires) = signed(php_url);
        let (download_now, download_expires) = signed(php_download_url);

        let mut disk = laravel::config::filesystems::S3Disk::new("koel", "eu-west-2").credentials("koel", "koel-secret");
        disk.endpoint = Some(endpoint.to_owned());
        disk.path_style = path_style == "true";
        if let Some(credentials) = &mut disk.credentials {
            credentials.session_token = token.map(str::to_owned);
        }
        let signer = S3UploadUrlSigner::for_disk(disk);
        let rust = signer.sign_at(key, 4321, now + expires.seconds(), now).await.unwrap();
        let rust_download = signer
            .sign_download_at(key, download_now + download_expires.seconds(), download_now)
            .await
            .unwrap();

        assert_eq!(rust.url, php_url);
        assert_eq!(rust_download, php_download_url);
        assert_eq!(php_url.contains("X-Amz-Security-Token="), token.is_some(), "{php_url}");
    }
}

// Where the signer finds its credentials.

/// The URL a signer with these static keys makes at `now`, for comparing signatures.
async fn signed_with(access_key: &str, secret: &str, token: Option<&str>, now: Timestamp) -> String {
    let mut disk = laravel::config::filesystems::S3Disk::new("koel", "us-east-1").credentials(access_key, secret);
    disk.endpoint = Some("https://storage.example.com".into());
    disk.path_style = true;
    if let Some(credentials) = &mut disk.credentials {
        credentials.session_token = token.map(str::to_owned);
    }

    S3UploadUrlSigner::for_disk(disk).sign_at("k.mp3", 10, now + 1.hours(), now).await.unwrap().url
}

#[laravel::test]
async fn presigning_takes_the_access_keys_and_session_token_from_the_environment() {
    let base = [
        ("AWS_ENDPOINT", "https://storage.example.com"),
        ("AWS_ACCESS_KEY_ID", "AKIAENV"),
        ("AWS_SECRET_ACCESS_KEY", "env-secret"),
    ];

    for token in [None, Some("env-session-token")] {
        let mut app = app::testing::configure().with_envs(S3_ENV).with_envs(base);
        if let Some(token) = token {
            app = app.with_env("AWS_SESSION_TOKEN", token);
        }

        app.create()
            .scope(async || {
                let now = Timestamp::now();
                let url = S3UploadUrlSigner::new().unwrap().sign_at("k.mp3", 10, now + 1.hours(), now).await.unwrap().url;

                assert!(query_value(&url, "X-Amz-Credential").starts_with("AKIAENV/"), "{url}");
                assert_eq!(
                    query(&url).into_iter().find(|(name, _)| name == "X-Amz-Security-Token").map(|(_, value)| value),
                    token.map(str::to_owned)
                );
                assert_eq!(url, signed_with("AKIAENV", "env-secret", token, now).await);
                // The token is part of what's signed.
                assert_ne!(
                    query_value(&url, "X-Amz-Signature"),
                    query_value(&signed_with("AKIAENV", "env-secret", Some("other"), now).await, "X-Amz-Signature")
                );
            })
            .await;
    }
}

/// A fake EC2 instance metadata service (IMDSv2) for the role `koel-role`, recording each request.
async fn fake_instance_metadata(expiration: &str) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let credentials = format!(
        r#"{{"Code":"Success","LastUpdated":"2026-12-02T00:00:00Z","Type":"AWS-HMAC","AccessKeyId":"ASIAROLE","SecretAccessKey":"role-secret","Token":"role-session-token","Expiration":"{expiration}"}}"#
    );

    let seen = requests.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else { return };
            let mut buffer = vec![0; 8192];
            let mut read = 0;
            while !buffer[..read].windows(4).any(|window| window == b"\r\n\r\n") {
                match socket.read(&mut buffer[read..]).await {
                    Ok(0) | Err(_) => break,
                    Ok(count) => read += count,
                }
            }
            let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
            let line = request.lines().next().unwrap_or_default().to_owned();
            let has_token = request.to_lowercase().contains("x-aws-ec2-metadata-token: imds-session");
            seen.lock().unwrap().push(line.clone());

            let (status, body) = match line.split(' ').take(2).collect::<Vec<_>>()[..] {
                ["PUT", "/latest/api/token"] => ("200 OK", "imds-session".to_owned()),
                ["GET", "/latest/meta-data/iam/security-credentials/"] if has_token => ("200 OK", "koel-role".to_owned()),
                ["GET", "/latest/meta-data/iam/security-credentials/koel-role"] if has_token => ("200 OK", credentials.clone()),
                ["GET", _] if !has_token => ("401 Unauthorized", String::new()),
                _ => ("404 Not Found", String::new()),
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nx-aws-ec2-metadata-token-ttl-seconds: 21600\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
        }
    });

    (endpoint, requests)
}

/// Without keys on the disk, the default chain finds the instance role's temporary credentials
/// (IMDSv2), and their session token is signed into the URL.
#[laravel::test]
async fn presigning_without_keys_uses_the_instance_role(_app: Application) {
    let (endpoint, requests) = fake_instance_metadata("2099-01-01T00:00:00Z").await;
    let mut disk = laravel::config::filesystems::S3Disk::new("koel", "us-east-1");
    disk.endpoint = Some("https://storage.example.com".into());
    disk.path_style = true;
    let chain = S3UploadUrlSigner::default_chain("us-east-1", Some(&endpoint)).await.unwrap();
    let signer = S3UploadUrlSigner::for_disk(disk).with_credentials_provider(chain);
    let now = Timestamp::now();

    let url = signer.sign_at("k.mp3", 10, now + 1.hours(), now).await.unwrap().url;

    assert!(query_value(&url, "X-Amz-Credential").starts_with("ASIAROLE/"), "{url}");
    assert_eq!(query_value(&url, "X-Amz-Security-Token"), "role-session-token");
    assert_eq!(url, signed_with("ASIAROLE", "role-secret", Some("role-session-token"), now).await);
    let requests = requests.lock().unwrap().clone();
    assert!(requests[0].starts_with("PUT /latest/api/token"), "{requests:?}");
    assert!(
        requests.iter().any(|line| line.starts_with("GET /latest/meta-data/iam/security-credentials/koel-role")),
        "{requests:?}"
    );
}

/// Keys on the disk win over the chain: the instance role isn't asked.
#[laravel::test]
async fn disk_keys_win_over_the_default_chain(_app: Application) {
    let (endpoint, requests) = fake_instance_metadata("2099-01-01T00:00:00Z").await;
    let mut disk = laravel::config::filesystems::S3Disk::new("koel", "us-east-1").credentials("AKIADISK", "disk-secret");
    disk.endpoint = Some("https://storage.example.com".into());
    disk.path_style = true;
    let chain = S3UploadUrlSigner::default_chain("us-east-1", Some(&endpoint)).await.unwrap();
    let now = Timestamp::now();

    let url = S3UploadUrlSigner::for_disk(disk)
        .with_credentials_provider(chain)
        .sign_at("k.mp3", 10, now + 1.hours(), now)
        .await
        .unwrap()
        .url;

    assert_eq!(url, signed_with("AKIADISK", "disk-secret", None, now).await);
    assert!(requests.lock().unwrap().is_empty());
}

/// With no credentials anywhere, presigning fails with a message saying so.
#[laravel::test]
async fn presigning_without_any_credentials_fails(_app: Application) {
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let chain = S3UploadUrlSigner::default_chain("us-east-1", Some(&endpoint)).await.unwrap();
    let signer =
        S3UploadUrlSigner::for_disk(laravel::config::filesystems::S3Disk::new("koel", "us-east-1")).with_credentials_provider(chain);

    let error = signer.sign("k.mp3", 10, Timestamp::now() + 1.hours()).await.unwrap_err();

    assert!(error.to_string().starts_with("No AWS credentials for presigned uploads"), "{error}");
}

// The presigned upload on a real S3 server.

#[laravel::test]
async fn a_presigned_upload_takes_only_the_signed_size_and_never_overwrites() {
    if !s3_server_runs() {
        return;
    }

    let directory = TempDir::new().unwrap();
    app_in(&directory, &[])
        .scope(async || {
            let key = format!("pending/rust-presign-test-{}.mp3", Ulid::generate());
            let presigned = S3UploadUrlSigner::new()
                .unwrap()
                .sign(&key, 5, laravel::now().timestamp() + 1.hours())
                .await
                .unwrap();
            let put = |body: &'static str| {
                client::put(&presigned.url)
                    .header("If-None-Match", "*")
                    .body(body, "audio/mpeg")
            };

            assert_eq!(put("123456").await.unwrap().status(), 403, "a larger body");
            assert_eq!(put("1234").await.unwrap().status(), 403, "a smaller body");
            assert_eq!(put("12345").await.unwrap().status(), 200, "the signed size");
            assert_eq!(put("54321").await.unwrap().status(), 412, "an overwrite");

            // Without `If-None-Match` the signature doesn't match.
            let response = client::put(&presigned.url).body("12345", "audio/mpeg").await.unwrap();
            assert_eq!(response.status(), 403);

            let disk = S3CompatibleStorage::disk().unwrap();
            assert_eq!(disk.get(&key).await.unwrap().as_ref(), b"12345");
            disk.delete(&key).await.unwrap();
        })
        .await;
}

#[laravel::test]
async fn s3_storage_round_trips_a_file_on_a_real_bucket() {
    if !s3_server_runs() {
        return;
    }

    let directory = TempDir::new().unwrap();
    let app = app_in(&directory, &[]);
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    app.scope(async || {
        let service = S3CompatibleStorage::new();
        let user = User::factory().create().await.unwrap();
        let bytes = std::fs::read(full_mp3()).unwrap();

        service.assert_supported().await.unwrap();
        service.test_setup().await.unwrap();

        let reference = service.store_uploaded_file(&uploaded_file(), &user).await.unwrap();
        let key = reference.location.strip_prefix("s3://koel/").unwrap().to_owned();
        assert_eq!(service.file_size(&key).await.unwrap(), Some(bytes.len() as u64));

        let local = service.local_path(&reference.location).await.unwrap();
        assert_eq!(std::fs::read(&local).unwrap(), bytes);

        let url = service.presigned_url(&key).await.unwrap();
        assert_eq!(client::get(&url).await.unwrap().bytes().as_ref(), bytes.as_slice());

        service.delete(&key, true).await.unwrap();
        let disk = S3CompatibleStorage::disk().unwrap();
        assert!(!disk.exists(&key).await.unwrap());
        assert_eq!(disk.size(&format!("backup/{key}.bak")).await.unwrap(), bytes.len() as u64);
        disk.delete(&format!("backup/{key}.bak")).await.unwrap();
    })
    .await;
}

// S3LambdaStorageTest

fn queen(bucket: &str, key: &str) -> LambdaSongEntry {
    LambdaSongEntry {
        bucket: bucket.into(),
        key: key.into(),
        artist_name: "Queen".into(),
        album_name: "A Night at the Opera".into(),
        album_artist_name: "Queen".into(),
        cover: None,
        title: "Bohemian Rhapsody".into(),
        duration: 355.5,
        track: 1,
        lyrics: "Is this the real life?".into(),
    }
}

async fn assert_is_queen(song: &Song, owner: &User) {
    let artist = Artist::find_or_fail(song.artist_id.clone().unwrap()).await.unwrap();
    let album = Album::find_or_fail(song.album_id.clone().unwrap()).await.unwrap();
    let album_artist = Artist::find_or_fail(album.artist_id.clone().unwrap()).await.unwrap();

    assert_eq!(artist.name(), "Queen");
    assert_eq!(album.name(), "A Night at the Opera");
    assert_eq!(album_artist.name(), "Queen");
    assert_eq!(song.title(), "Bohemian Rhapsody");
    assert_eq!(song.length, 355.5);
    assert_eq!(song.lyrics(), "Is this the real life?");
    assert_eq!(song.track, Some(1));
    assert_eq!(song.owner_id, Some(owner.id));
    assert!(song.is_public);
    assert_eq!(song.storage, SongStorageType::S3Lambda);
    assert_eq!(song.path, "s3://foo/bar");
}

#[laravel::test]
async fn lambda_creates_a_song_entry(_app: Application) {
    let admin = users::get_or_create_first_admin().await.unwrap();

    let (song, _) = S3LambdaStorage::new().create_song_entry(queen("foo", "bar")).await.unwrap();

    assert_is_queen(&Song::find_or_fail(song.id).await.unwrap(), &admin).await;
}

#[laravel::test]
async fn lambda_updates_the_song_entry_at_the_same_path(_app: Application) {
    let admin = users::get_or_create_first_admin().await.unwrap();
    let song = create!(Song::factory() { path: "s3://foo/bar", storage: SongStorageType::S3Lambda })
        .await
        .unwrap();

    S3LambdaStorage::new().create_song_entry(queen("foo", "bar")).await.unwrap();

    assert_eq!(Song::query().count().await.unwrap(), 1);
    assert_is_queen(&Song::find_or_fail(song.id).await.unwrap(), &admin).await;
}

#[laravel::test]
async fn lambda_gives_the_album_its_own_artist_and_cover(_app: Application) {
    let cover = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/cover.png")).unwrap();
    let entry = LambdaSongEntry {
        album_artist_name: "Various Artists".into(),
        cover: Some(LambdaCover::Data(base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            cover,
        ))),
        ..queen("foo", "bar")
    };

    let (song, _) = S3LambdaStorage::new().create_song_entry(entry).await.unwrap();

    let album = Album::find_or_fail(song.album_id.clone().unwrap()).await.unwrap();
    assert_eq!(Artist::find_or_fail(album.artist_id.clone().unwrap()).await.unwrap().name(), "Various Artists");
    assert_eq!(Artist::find_or_fail(song.artist_id.clone().unwrap()).await.unwrap().name(), "Queen");
    let cover = album.cover.clone().expect("a cover");
    app::media::image::ImageStorage::disk().unwrap().delete(&cover).await.unwrap();
}

#[laravel::test]
async fn lambda_deletes_a_song_entry(_app: Application) {
    let song = create!(Song::factory() { path: "s3://foo/bar", storage: SongStorageType::S3Lambda })
        .await
        .unwrap();
    let storage = S3LambdaStorage::new();

    storage.delete_song_entry("foo", "bar").await.unwrap();

    assert!(Song::find(song.id).await.unwrap().is_none());
    let error = storage.delete_song_entry("foo", "bar").await.unwrap_err();
    assert_eq!(error.to_string(), "The song at path s3://foo/bar cannot be found.");
}

#[laravel::test]
async fn lambda_storage_neither_uploads_nor_deletes_files(_app: Application) {
    let storage = S3LambdaStorage::new();
    let user = User::factory().create().await.unwrap();

    let error = storage.store_uploaded_file(&full_mp3(), &user).await.unwrap_err();
    assert_eq!(storage_error(&error), Some(StorageError::NotImplemented("Lambda storage does not support uploading.")));
    let error = storage.delete("key.mp3", false).await.unwrap_err();
    assert_eq!(error.to_string(), "Lambda storage does not support deleting from filesystem.");
}

// DeleteSongFilesJobTest

#[laravel::test]
async fn the_delete_job_deletes_each_file_and_survives_failures() {
    let directory = TempDir::new().unwrap();
    for (backup, survivor) in [("true", Some("first.mp3.bak")), ("false", None)] {
        let first = directory.path().join("first.mp3");
        let second = directory.path().join("second.mp3");
        std::fs::write(&first, "1").unwrap();
        std::fs::write(&second, "2").unwrap();

        app_in(&directory, &[("BACKUP_ON_DELETE", backup)])
            .scope(async || {
                let missing = directory.path().join("missing.mp3");
                let files = [&missing, &first, &second]
                    .map(|path| SongFileInfo::new(path.to_string_lossy(), SongStorageType::Local))
                    .to_vec();

                DeleteSongFiles { files }.dispatch_sync().await.unwrap();
            })
            .await;

        assert!(!first.exists());
        assert!(!second.exists());
        assert_eq!(directory.path().join("second.mp3.bak").exists(), survivor.is_some());
        if let Some(survivor) = survivor {
            assert!(directory.path().join(survivor).exists());
            std::fs::remove_file(directory.path().join("first.mp3.bak")).unwrap();
            std::fs::remove_file(directory.path().join("second.mp3.bak")).unwrap();
        }
    }
}

// RemoteDiskStorage::getReusableLocalCopy

#[laravel::test]
async fn a_reusable_local_copy_is_made_once_and_then_reused() {
    let directory = TempDir::new().unwrap();
    app_in(&directory, &[])
        .scope(async || {
            let copies = AtomicUsize::new(0);
            let copy = || async {
                copies.fetch_add(1, Ordering::SeqCst);
                let path = storage::temporary_local_path("music/song.mp3")?;
                std::fs::write(&path, "audio")?;

                Ok(path)
            };

            let first = storage::reusable_local_copy("sftp", "music/song.mp3", copy).await.unwrap();
            let stale = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
            std::fs::File::options().append(true).open(&first).unwrap().set_modified(stale).unwrap();
            let second = storage::reusable_local_copy("sftp", "music/song.mp3", copy).await.unwrap();
            let other_disk = storage::reusable_local_copy("webdav", "music/song.mp3", copy).await.unwrap();

            assert_eq!(first, second);
            assert_ne!(first, other_disk);
            assert_eq!(copies.load(Ordering::SeqCst), 2);
            assert_eq!(std::fs::read(&first).unwrap(), b"audio");
            assert!(std::fs::metadata(&second).unwrap().modified().unwrap() > stale, "touched on reuse");
            let name = first.file_name().unwrap().to_string_lossy().into_owned();
            assert!(name.starts_with("stream_") && name.ends_with("_song.mp3"), "{name}");
            // Only the reusable copies are left in tmp: the temporary copies were moved there.
            let tmp = app::helpers::artifact_path(Some("tmp/"), false).unwrap();
            assert_eq!(std::fs::read_dir(tmp).unwrap().count(), 2);
        })
        .await;
}
