//! SFTP and WebDAV song storage. Ports
//! tests/Integration/KoelPlus/Services/SongStorages/{SftpStorageTest,WebDAVStorageTest}.php
//! against real servers instead of PHP's `Storage::fake`: the orb's `sftp` (rclone on port 2022) and
//! `webdav` (rclone on port 8300) services, which CI starts too. Each test returns early when its
//! server isn't listening. Paths are unique per test, so tests share the servers safely. rclone
//! takes only Basic auth, so a small in-process WebDAV server that demands Digest checks the
//! fallback PHP's client (curl) negotiates.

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

// Digest auth, against a WebDAV server that refuses Basic.

/// A minimal WebDAV server, files in memory, that answers every request without a valid Digest
/// `Authorization` (MD5, `qop=auth`) with a 401 challenge, and counts those 401s.
struct DigestServer {
    url: String,
    challenges: Arc<std::sync::atomic::AtomicUsize>,
}

const DIGEST_REALM: &str = "koel digest";
const DIGEST_NONCE: &str = "dcd98b7102dd2f0e8b11d0f600bfb0c093";

fn md5_hex(text: &str) -> String {
    use md5::Digest as _;
    md5::Md5::digest(text.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Whether `header` is a Digest answer for `method` and `target` by koel:koel-digest.
fn valid_digest(header: &str, method: &str, target: &str) -> bool {
    let Some(params) = header.strip_prefix("Digest ") else {
        return false;
    };
    let param = |name: &str| {
        params.split(", ").find_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            (key == name).then(|| value.trim_matches('"').to_owned())
        })
    };
    let (Some(username), Some(uri), Some(nc), Some(cnonce), Some(response)) =
        (param("username"), param("uri"), param("nc"), param("cnonce"), param("response"))
    else {
        return false;
    };

    let ha1 = md5_hex(&format!("{username}:{DIGEST_REALM}:koel-digest"));
    let ha2 = md5_hex(&format!("{method}:{uri}"));
    username == "koel"
        && uri == target
        && param("qop").as_deref() == Some("auth")
        && param("nonce").as_deref() == Some(DIGEST_NONCE)
        && response == md5_hex(&format!("{ha1}:{DIGEST_NONCE}:{nc}:{cnonce}:auth:{ha2}"))
}

impl DigestServer {
    async fn start() -> Self {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let challenges = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let files = Arc::new(std::sync::Mutex::new(std::collections::HashMap::<String, Vec<u8>>::new()));
        let counter = challenges.clone();

        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else { return };
                let (files, counter) = (files.clone(), counter.clone());
                tokio::spawn(async move {
                    let mut buffer = Vec::new();
                    let mut chunk = [0u8; 8192];
                    let head_end = loop {
                        let read = socket.read(&mut chunk).await.unwrap_or(0);
                        if read == 0 {
                            return;
                        }
                        buffer.extend_from_slice(&chunk[..read]);
                        if let Some(at) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                            break at + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
                    let mut lines = head.split("\r\n");
                    let mut request_line = lines.next().unwrap_or_default().split(' ');
                    let (method, target) = (request_line.next().unwrap_or_default().to_owned(), request_line.next().unwrap_or_default().to_owned());
                    let headers: Vec<(String, String)> = lines
                        .filter_map(|line| line.split_once(':').map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned())))
                        .collect();
                    let header = |name: &str| headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone());
                    let length: usize = header("content-length").and_then(|value| value.parse().ok()).unwrap_or(0);
                    while buffer.len() < head_end + length {
                        let read = socket.read(&mut chunk).await.unwrap_or(0);
                        if read == 0 {
                            break;
                        }
                        buffer.extend_from_slice(&chunk[..read]);
                    }
                    let body = buffer[head_end..].to_vec();

                    let (status, extra, payload): (&str, String, Vec<u8>) =
                        if !header("authorization").is_some_and(|value| valid_digest(&value, &method, &target)) {
                            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            let challenge = format!("WWW-Authenticate: Basic realm=\"nope\"\r\nWWW-Authenticate: Digest realm=\"{DIGEST_REALM}\", qop=\"auth,auth-int\", nonce=\"{DIGEST_NONCE}\", opaque=\"5ccc069c403ebaf9f0171e9517f40e41\", algorithm=MD5\r\n");
                            ("401 Unauthorized", challenge, Vec::new())
                        } else {
                            let path = target.trim_end_matches('/').to_owned();
                            let mut files = files.lock().unwrap();
                            let is_dir = path.is_empty() || files.keys().any(|key| key.starts_with(&format!("{path}/")));
                            match method.as_str() {
                                "PUT" => {
                                    files.insert(path, body);
                                    ("201 Created", String::new(), Vec::new())
                                }
                                "GET" => match files.get(&path) {
                                    Some(contents) => ("200 OK", String::new(), contents.clone()),
                                    None => ("404 Not Found", String::new(), Vec::new()),
                                },
                                "DELETE" => match files.remove(&path) {
                                    Some(_) => ("204 No Content", String::new(), Vec::new()),
                                    None => ("404 Not Found", String::new(), Vec::new()),
                                },
                                "COPY" => {
                                    let destination = header("destination").unwrap_or_default();
                                    let destination = destination.split_once("://").map_or("", |(_, rest)| rest);
                                    let destination = destination.find('/').map_or("", |at| &destination[at..]).to_owned();
                                    match files.get(&path).cloned() {
                                        Some(contents) => {
                                            files.insert(destination, contents);
                                            ("201 Created", String::new(), Vec::new())
                                        }
                                        None => ("404 Not Found", String::new(), Vec::new()),
                                    }
                                }
                                "PROPFIND" => {
                                    let prop = match (files.get(&path), is_dir) {
                                        (Some(contents), _) => format!("<d:getcontentlength>{}</d:getcontentlength><d:resourcetype/>", contents.len()),
                                        (None, true) => "<d:resourcetype><d:collection/></d:resourcetype>".to_owned(),
                                        (None, false) => String::new(),
                                    };
                                    if prop.is_empty() {
                                        ("404 Not Found", String::new(), Vec::new())
                                    } else {
                                        let xml = format!("<?xml version=\"1.0\"?><d:multistatus xmlns:d=\"DAV:\"><d:response><d:href>{target}</d:href><d:propstat><d:prop>{prop}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>");
                                        ("207 Multi-Status", String::new(), xml.into_bytes())
                                    }
                                }
                                _ => ("405 Method Not Allowed", String::new(), Vec::new()),
                            }
                        };

                    let response = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n", payload.len());
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.write_all(&payload).await;
                    let _ = socket.shutdown().await;
                });
            }
        });

        Self { url, challenges }
    }

    fn challenges(&self) -> usize {
        self.challenges.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[laravel::test]
async fn webdav_falls_back_to_digest_when_the_server_asks_for_it() {
    let server = DigestServer::start().await;
    let directory = TempDir::new().unwrap();
    app_in(&directory, &[("WEBDAV_BASE_URL", &server.url), ("WEBDAV_PASSWORD", "koel-digest")])
        .scope(async || {
            round_trips(SongStorageType::WebDav, "webdav").await;
            // The storage's first request learns the challenge; the rest answer it up front.
            assert_eq!(server.challenges(), 1);

            let service = WebDavStorage::new();
            let before = server.challenges();
            service.disk().put("digest/once.mp3", b"twelve bytes".to_vec()).await.unwrap();
            assert_eq!(service.file_size("digest/once.mp3").await.unwrap(), Some(12));
            assert_eq!(read_back(&service, "digest/once.mp3").await, b"twelve bytes");
            service.delete("digest/once.mp3", false).await.unwrap();
            assert_eq!(server.challenges(), before + 1, "only the first request is challenged");
        })
        .await;
}

#[laravel::test]
async fn webdav_digest_with_a_wrong_password_fails_without_looping() {
    let server = DigestServer::start().await;
    let directory = TempDir::new().unwrap();
    app_in(&directory, &[("WEBDAV_BASE_URL", &server.url), ("WEBDAV_PASSWORD", "wrong")])
        .scope(async || {
            let error = WebDavStorage::new().disk().put("song.mp3", b"x".to_vec()).await.unwrap_err();
            assert!(error.to_string().contains("401"), "{error}");
            assert_eq!(server.challenges(), 2, "Basic, then one Digest attempt");
        })
        .await;
}
