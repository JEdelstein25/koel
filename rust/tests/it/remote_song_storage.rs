//! SFTP and WebDAV song storage. Ports
//! tests/Integration/KoelPlus/Services/SongStorages/{SftpStorageTest,WebDAVStorageTest}.php
//! against real servers instead of PHP's `Storage::fake`: the orb's `sftp` (rclone on port 2022) and
//! `webdav` (rclone on port 8300) services, which CI starts too. Each test returns early when its
//! server isn't listening. Paths are unique per test, so tests share the servers safely.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use app::enums::{Edition, SongStorageType};
use app::helpers::{TestableIdentifier, Ulid};
use app::media::storage::{self, RemoteDisk, RemoteDiskStorage, SftpStorage, SongStorage, UploadReference, WebDavStorage};
use app::models::User;
use app::services::license::LicenseStatus;
use laravel::Application;
use laravel::http::client;
use tempfile::TempDir;

const SFTP_ENV: [(&str, &str); 5] = [
    ("SFTP_HOST", "127.0.0.1"),
    ("SFTP_PORT", "2022"),
    ("SFTP_USERNAME", "koel"),
    ("SFTP_PASSWORD", "koel-sftp"),
    ("SFTP_ROOT", "/"),
];

const WEBDAV_BASE_URL: &str = "http://127.0.0.1:8300";
const WEBDAV_ENV: [(&str, &str); 3] = [
    ("WEBDAV_BASE_URL", WEBDAV_BASE_URL),
    ("WEBDAV_USERNAME", "koel"),
    ("WEBDAV_PASSWORD", "koel-webdav"),
];

/// tests/songs/full.mp3.
fn full_mp3() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/songs/full.mp3")
}

fn listening(port: u16) -> bool {
    let up = std::net::TcpStream::connect(("127.0.0.1", port)).is_ok();
    if !up {
        eprintln!("skipped: nothing listens on 127.0.0.1:{port}");
    }

    up
}

/// A Plus application with its own artifacts directory, the servers' settings and `envs`.
fn app_in(directory: &TempDir, envs: &[(&str, &str)]) -> Application {
    let app = app::testing::configure()
        .with_env("ARTIFACTS_PATH", directory.path().join("artifacts").to_string_lossy())
        .with_envs(SFTP_ENV)
        .with_envs(WEBDAV_ENV)
        .with_envs(envs.iter().copied())
        .create();
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);

    app
}

/// A copy of full.mp3 at `<artifacts>/tmp/random/song.mp3`, as the PHP tests make.
fn uploaded_file() -> PathBuf {
    let path = app::helpers::artifact_path(Some("tmp/random/song.mp3"), true).unwrap();
    std::fs::copy(full_mp3(), &path).unwrap();

    path
}

/// A path no other test uses, under `koel-tests/` (the servers keep the emptied directories).
fn unique(name: &str) -> String {
    format!("koel-tests/{}/{name}", Ulid::generate())
}

async fn read_back<D: RemoteDisk>(service: &RemoteDiskStorage<D>, path: &str) -> Vec<u8> {
    std::fs::read(service.copy_to_local(path).await.unwrap()).unwrap()
}

/// Runs the PHP tests shared by both storages on `make()`'s storage for `storage_type`.
async fn round_trips(storage_type: SongStorageType, scheme: &str) {
    let service = storage::make(storage_type).unwrap();
    assert_eq!(service.storage_type(), storage_type);

    // storeUploadedFile
    Ulid::freeze(Some("random"));
    let user = User::factory().create().await.unwrap();
    let upload = uploaded_file();
    let reference = service.store_uploaded_file(&upload, &user).await.unwrap();
    Ulid::unfreeze();

    let path = format!("{}__random__song.mp3", user.public_id.clone().unwrap());
    assert_eq!(reference.location, format!("{scheme}://{path}"));
    assert_eq!(reference.local_path, upload);
    assert_eq!(reference.original_file_name, "song.mp3");
    let full = std::fs::read(full_mp3()).unwrap();
    assert_eq!(std::fs::read(service.local_path(&reference.location).await.unwrap()).unwrap(), full);
    assert_eq!(service.file_size(&path).await.unwrap(), Some(full.len() as u64));

    // deleteSong, with the backup PHP keeps when BACKUP_ON_DELETE is on.
    service.delete(&path, true).await.unwrap();
    assert_eq!(service.file_size(&path).await.unwrap(), None);
    let backup = format!("{path}.bak");
    assert_eq!(std::fs::read(service.local_path(&backup).await.unwrap()).unwrap(), full);
    service.delete(&backup, false).await.unwrap();
    assert_eq!(service.file_size(&format!("{backup}.bak")).await.unwrap(), None, "no backup asked for");
    assert_eq!(service.file_size(&backup).await.unwrap(), None);

    // Deleting what isn't there is fine, as in PHP.
    service.delete(&path, false).await.unwrap();

    // undoUpload
    let upload = uploaded_file();
    let reference = service.store_uploaded_file(&upload, &user).await.unwrap();
    let path = reference.location.strip_prefix(&format!("{scheme}://")).unwrap().to_owned();
    assert!(service.file_size(&path).await.unwrap().is_some());
    service
        .undo_upload(&UploadReference {
            location: reference.location.clone(),
            local_path: upload.clone(),
            original_file_name: "song.mp3".into(),
        })
        .await
        .unwrap();
    assert_eq!(service.file_size(&path).await.unwrap(), None);
    assert!(!upload.exists());

    // testSetup writes and deletes test.txt.
    service.test_setup().await.unwrap();
    assert_eq!(service.file_size("test.txt").await.unwrap(), None);
}

// SftpStorageTest

#[laravel::test]
async fn sftp_stores_reads_and_deletes_songs() {
    if !listening(2022) {
        return;
    }
    let directory = TempDir::new().unwrap();
    app_in(&directory, &[])
        .scope(async || round_trips(SongStorageType::Sftp, "sftp").await)
        .await;
}

#[laravel::test]
async fn sftp_copies_to_local_creating_and_reading_nested_paths() {
    if !listening(2022) {
        return;
    }
    let directory = TempDir::new().unwrap();
    app_in(&directory, &[])
        .scope(async || {
            let service = SftpStorage::new();
            let path = unique("music/test-song.mp3");
            service.disk().put(&path, b"fake mp3 content".to_vec()).await.unwrap();

            let local = service.copy_to_local(&path).await.unwrap();

            assert_eq!(std::fs::read(&local).unwrap(), b"fake mp3 content");
            assert!(local.starts_with(directory.path().join("artifacts/tmp")));
            assert!(local.to_string_lossy().ends_with("_test-song.mp3"));
            service.delete(&path, false).await.unwrap();
        })
        .await;
}

#[laravel::test]
async fn sftp_downloads_a_remote_file_once_for_repeated_streaming() {
    if !listening(2022) {
        return;
    }
    let directory = TempDir::new().unwrap();
    app_in(&directory, &[])
        .scope(async || {
            let service = SftpStorage::new();
            let path = unique("music/reused-song.mp3");
            service.disk().put(&path, b"fake mp3 content".to_vec()).await.unwrap();

            let first = service.reusable_local_copy(&path).await.unwrap();
            let stale = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 86400);
            std::fs::File::options().append(true).open(&first).unwrap().set_modified(stale).unwrap();
            service.disk().put(&path, b"changed content".to_vec()).await.unwrap();
            let second = service.reusable_local_copy(&path).await.unwrap();

            assert_eq!(first, second);
            assert_eq!(std::fs::read(&second).unwrap(), b"fake mp3 content");
            assert!(std::fs::metadata(&second).unwrap().modified().unwrap() > stale);
            service.delete(&path, false).await.unwrap();
        })
        .await;
}

#[laravel::test]
async fn sftp_reads_file_sizes() {
    if !listening(2022) {
        return;
    }
    let directory = TempDir::new().unwrap();
    app_in(&directory, &[])
        .scope(async || {
            let service = SftpStorage::new();
            let path = unique("song.mp3");
            service.disk().put(&path, b"fake content".to_vec()).await.unwrap();

            assert_eq!(service.file_size(&path).await.unwrap(), Some(12));
            assert_eq!(service.file_size(&unique("missing.mp3")).await.unwrap(), None);
            // A directory has no file size.
            let folder = path.rsplit_once('/').unwrap().0;
            assert_eq!(service.file_size(folder).await.unwrap(), None);
            service.delete(&path, false).await.unwrap();
        })
        .await;
}

#[laravel::test]
async fn sftp_keeps_files_under_its_root() {
    if !listening(2022) {
        return;
    }
    let directory = TempDir::new().unwrap();
    let root = unique("library");
    app_in(&directory, &[("SFTP_ROOT", &format!("{root}//"))])
        .scope(async || {
            let rooted = SftpStorage::new();
            rooted.disk().put("artist/song.mp3", b"under the root".to_vec()).await.unwrap();

            let plain = SftpStorage::on(app::media::storage::SftpDisk::new(app::config::filesystems::SftpDisk {
                root: String::new(),
                ..laravel::config().section::<app::config::filesystems::SftpDisk>().clone()
            }));
            assert_eq!(read_back(&plain, &format!("{root}/artist/song.mp3")).await, b"under the root");
            assert_eq!(read_back(&rooted, "artist/song.mp3").await, b"under the root");
            rooted.delete("artist/song.mp3", false).await.unwrap();
            assert_eq!(plain.file_size(&format!("{root}/artist/song.mp3")).await.unwrap(), None);
        })
        .await;
}

#[laravel::test]
async fn sftp_fails_with_wrong_credentials() {
    if !listening(2022) {
        return;
    }
    let directory = TempDir::new().unwrap();
    app_in(&directory, &[("SFTP_PASSWORD", "wrong")])
        .scope(async || {
            let error = SftpStorage::new().test_setup().await.unwrap_err();
            assert_eq!(error.to_string(), "Unable to authenticate using a password.");
        })
        .await;
}

// WebDAVStorageTest

#[laravel::test]
async fn webdav_stores_reads_and_deletes_songs() {
    if !listening(8300) {
        return;
    }
    let directory = TempDir::new().unwrap();
    app_in(&directory, &[])
        .scope(async || round_trips(SongStorageType::WebDav, "webdav").await)
        .await;
}

#[laravel::test]
async fn webdav_copies_to_local_creating_and_reading_nested_paths() {
    if !listening(8300) {
        return;
    }
    let directory = TempDir::new().unwrap();
    app_in(&directory, &[])
        .scope(async || {
            let service = WebDavStorage::new();
            let path = unique("music/test song & ü.mp3");
            service.disk().put(&path, b"fake mp3 content".to_vec()).await.unwrap();

            assert_eq!(read_back(&service, &path).await, b"fake mp3 content");
            service.delete(&path, false).await.unwrap();
            assert_eq!(service.file_size(&path).await.unwrap(), None);
        })
        .await;
}

#[laravel::test]
async fn webdav_keeps_files_under_its_path_prefix() {
    if !listening(8300) {
        return;
    }
    let directory = TempDir::new().unwrap();
    let prefix = unique("library");
    app_in(&directory, &[("WEBDAV_PATH_PREFIX", &format!("/{prefix}/")), ("WEBDAV_BASE_URL", " http://127.0.0.1:8300 ")])
        .scope(async || {
            let service = WebDavStorage::new();
            service.disk().put("artist/song.mp3", b"under the prefix".to_vec()).await.unwrap();

            // Read straight from the server, with each segment encoded.
            let url = format!("{WEBDAV_BASE_URL}/{prefix}/artist/song.mp3");
            let response = client::get(url.clone()).basic_auth("koel", "koel-webdav").send().await.unwrap();
            assert_eq!(response.status().as_u16(), 200, "{url}");
            assert_eq!(response.bytes().as_ref(), b"under the prefix");
            assert_eq!(service.file_size("artist/song.mp3").await.unwrap(), Some(16));

            service.delete("artist/song.mp3", true).await.unwrap();
            let backup = client::get(format!("{url}.bak")).basic_auth("koel", "koel-webdav").send().await.unwrap();
            assert_eq!(backup.bytes().as_ref(), b"under the prefix");
            service.delete("artist/song.mp3.bak", false).await.unwrap();
            assert_eq!(service.file_size("artist/song.mp3.bak").await.unwrap(), None);
        })
        .await;
}

#[laravel::test]
async fn webdav_fails_with_wrong_credentials() {
    if !listening(8300) {
        return;
    }
    let directory = TempDir::new().unwrap();
    app_in(&directory, &[("WEBDAV_PASSWORD", "wrong")])
        .scope(async || {
            let service = WebDavStorage::new();
            assert!(service.test_setup().await.is_err());
            assert_eq!(service.file_size("anything.mp3").await.unwrap(), None);
        })
        .await;
}
