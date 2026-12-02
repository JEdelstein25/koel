//! Streaming and transcoding songs on cloud storage (S3, S3 Lambda, Dropbox) and remote disks
//! (SFTP, WebDAV). Ports tests/Integration/Services/Transcoding/CloudTranscodingStrategyTest.php,
//! RemoteDiskTranscodingStrategyTest.php and tests/Unit/Services/Streamer/Adapters/RemoteDiskStreamerAdapterTest.php
//! (tests/Integration/KoelPlus/Services/Streamer/StreamerTest.php is `resolve_adapters` in
//! song_play.rs) against the orb's real servers instead of PHP's mocks: versitygw on port 9000,
//! rclone's SFTP on 2022 and WebDAV on 8300, which CI starts too. Each test returns early when its
//! server isn't listening. Paths are unique per test, so tests share the servers safely.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use app::enums::{Edition, SongStorageType};
use app::helpers::{TestableIdentifier, Ulid, artifact_path};
use app::media::storage::{CloudStorage, RemoteDisk, S3CompatibleStorage, SftpStorage, WebDavStorage};
use app::models::{Song, Transcode, User};
use app::services::license::LicenseStatus;
use app::services::token_manager;
use app::services::transcoding::TranscodingStrategy;
use laravel::http::client;
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::process::{self, Invocation, ProcessFake};
use tempfile::TempDir;

const BLANK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/songs/blank.mp3");
const FULL_MP3: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/songs/full.mp3");
const FLAC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/songs/full-vorbis-comments.flac");

const SERVERS_ENV: [(&str, &str); 14] = [
    ("AWS_ACCESS_KEY_ID", "koel"),
    ("AWS_SECRET_ACCESS_KEY", "koel-secret"),
    ("AWS_REGION", "us-east-1"),
    ("AWS_BUCKET", "koel"),
    ("AWS_ENDPOINT", "http://127.0.0.1:9000"),
    ("AWS_USE_PATH_STYLE_ENDPOINT", "true"),
    ("SFTP_HOST", "127.0.0.1"),
    ("SFTP_PORT", "2022"),
    ("SFTP_USERNAME", "koel"),
    ("SFTP_PASSWORD", "koel-sftp"),
    ("SFTP_ROOT", "/"),
    ("WEBDAV_BASE_URL", "http://127.0.0.1:8300"),
    ("WEBDAV_USERNAME", "koel"),
    ("WEBDAV_PASSWORD", "koel-webdav"),
];

/// What the fake ffmpeg writes as the transcode.
const TRANSCODED: &[u8] = b"not really an m4a";
/// `md5(TRANSCODED)`.
const TRANSCODED_MD5: &str = "e7b83d68794c4cf06bd528d1de4d45f5";

fn listening(port: u16) -> bool {
    let up = std::net::TcpStream::connect(("127.0.0.1", port)).is_ok();
    if !up {
        eprintln!("skipped: nothing listens on 127.0.0.1:{port}");
    }

    up
}

/// Runs `test` in an application with its own artifacts directory, the servers' settings and
/// `envs`, as Plus unless `community`.
async fn run<F>(community: bool, envs: &[(&str, &str)], test: F)
where
    F: AsyncFnOnce(&Application),
{
    let directory = TempDir::new().unwrap();
    let app: Application = app::testing::configure()
        .with_env("ARTIFACTS_PATH", directory.path().join("artifacts").to_string_lossy())
        .with_envs(SERVERS_ENV)
        .with_envs(envs.iter().copied())
        .create();
    let edition = if community { Edition::Community } else { Edition::Plus };
    app.swap_as(Arc::new(edition) as Arc<dyn LicenseStatus>);

    app.scope(async || test(&app).await).await;
}

/// A key or path no other test uses, under `koel-tests/`.
fn unique(name: &str) -> String {
    format!("koel-tests/{}/{name}", Ulid::generate())
}

fn arguments(process: &Invocation) -> Vec<String> {
    process
        .arguments()
        .iter()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect()
}

/// An ffmpeg without libfdk_aac that writes [`TRANSCODED`] to its last argument and exits with
/// `exit_code`.
fn fake_ffmpeg(exit_code: i32) -> ProcessFake {
    process::fake().with("*-encoders", "").with("*", move |process: &Invocation| {
        let destination = arguments(process).pop().expect("a destination");
        std::fs::write(destination, TRANSCODED).expect("the fake transcode is written");
        process::result().exit_code(exit_code)
    })
}

/// The input (`-i`) of the one transcode that ran.
fn transcoded_input(processes: &ProcessFake) -> String {
    let transcodes: Vec<Vec<String>> = processes
        .ran()
        .iter()
        .map(arguments)
        .filter(|arguments| !arguments.contains(&"-encoders".to_owned()))
        .collect();
    assert_eq!(transcodes.len(), 1, "{transcodes:?}");
    let at = transcodes[0].iter().position(|argument| argument == "-i").expect("an input");

    transcodes[0][at + 1].clone()
}

fn transcodes_ran(processes: &ProcessFake) -> bool {
    processes
        .ran()
        .iter()
        .any(|process| !arguments(process).contains(&"-encoders".to_owned()))
}

fn artifact(sub_path: &str) -> PathBuf {
    artifact_path(Some(sub_path), false).unwrap()
}

/// The files in the artifacts' `tmp` directory.
fn tmp_files() -> Vec<String> {
    std::fs::read_dir(artifact("tmp"))
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

async fn the_transcode(song: &Song) -> Transcode {
    Transcode::query()
        .filter(laravel::db::col("song_id").eq(song.id.to_string()))
        .first()
        .await
        .unwrap()
        .expect("a transcode")
}

async fn transcode_count() -> usize {
    Transcode::query().get().await.unwrap().len()
}

/// A user with access to `song` and their audio token.
async fn audio_token() -> String {
    let user = User::factory().create().await.unwrap();
    token_manager::create_composite_token(&user).await.unwrap().audio_token
}

/// A song on S3 whose object holds `file`'s bytes.
async fn song_on_s3(file: &str, name: &str) -> (Song, String) {
    let key = unique(name);
    S3CompatibleStorage::new()
        .upload_to_storage(&key, Path::new(file))
        .await
        .unwrap();
    let song = create!(Song::factory() {
        storage: SongStorageType::S3,
        path: format!("s3://koel/{key}"),
        mime_type: if name.ends_with(".flac") { "audio/flac" } else { "audio/mpeg" },
    })
    .await
    .unwrap();

    (song, key)
}

fn presigned_for(url: &str, key: &str) -> bool {
    url.starts_with(&format!("http://127.0.0.1:9000/koel/{key}?")) && url.contains("X-Amz-Signature=")
}

// S3CompatibleStreamerAdapter

#[laravel::test]
async fn redirect_an_s3_song_to_its_presigned_url_that_plays_and_seeks() {
    if !listening(9000) {
        return;
    }
    run(false, &[], async |app| {
        let (song, key) = song_on_s3(FULL_MP3, "song.mp3").await;
        let token = audio_token().await;

        let response = app
            .get(format!("/play/{}?t={token}", song.id))
            .await;

        response.assert_status(302);
        let location = response.header("location").expect("a redirect").to_owned();
        assert!(presigned_for(&location, &key), "{location}");
        // An hour, as PHP's `now()->addHour()` signs it.
        assert!(location.contains("&X-Amz-Expires=3600&"), "{location}");
        let whole = client::get(&location).await.unwrap();
        assert_eq!(whole.bytes().as_ref(), std::fs::read(FULL_MP3).unwrap().as_slice());
        let seek = client::get(&location).header("range", "bytes=100-199").await.unwrap();
        assert_eq!(seek.status(), 206);
        assert_eq!(seek.bytes().len(), 100);
    })
    .await;
}

#[laravel::test]
async fn refuse_s3_but_redirect_s3_lambda_songs_in_community() {
    if !listening(9000) {
        return;
    }
    run(true, &[], async |app| {
        let (song, _) = song_on_s3(FULL_MP3, "song.mp3").await;
        let token = audio_token().await;

        app.get(format!("/play/{}?t={token}", song.id)).await.assert_server_error();

        let lambda = create!(Song::factory() {
            storage: SongStorageType::S3Lambda,
            path: "s3://koel/lambda/song.mp3",
            mime_type: "audio/mpeg",
        })
        .await
        .unwrap();
        let response = app.get(format!("/play/{}?t={token}", lambda.id)).await;
        response.assert_status(302);
        assert!(presigned_for(response.header("location").unwrap(), "lambda/song.mp3"));
    })
    .await;
}

// CloudTranscodingStrategyTest

#[laravel::test]
async fn transcode_a_cloud_song_from_its_presigned_url_and_upload_the_transcode() {
    if !listening(9000) {
        return;
    }
    run(false, &[], async |_app| {
        let processes = fake_ffmpeg(0);
        let (song, song_key) = song_on_s3(FLAC, "key.flac").await;
        let ulid = Ulid::freeze(None);
        let transcode_key = format!("transcodes/128/{ulid}.m4a");

        let location = TranscodingStrategy::Cloud
            .get_transcode_location(&song, 128, None)
            .await
            .unwrap();

        assert!(presigned_for(&location, &transcode_key), "{location}");
        assert!(presigned_for(&transcoded_input(&processes), &song_key));
        assert_eq!(client::get(&location).await.unwrap().bytes().as_ref(), TRANSCODED);
        let transcode = the_transcode(&song).await;
        assert_eq!(transcode.location, transcode_key);
        assert_eq!(transcode.bit_rate, 128);
        assert!(!transcode.is_preview);
        assert_eq!(transcode.hash, TRANSCODED_MD5);
        assert_eq!(transcode.file_size, Some(TRANSCODED.len() as i64));
        // The temporary transcode is gone.
        assert!(!artifact(&format!("tmp/{ulid}.m4a")).exists());

        TranscodingStrategy::Cloud
            .delete_transcode_file(&transcode_key, SongStorageType::S3)
            .await
            .unwrap();
        assert!(!S3CompatibleStorage::disk().unwrap().exists(&transcode_key).await.unwrap());
    })
    .await;
}

#[laravel::test]
async fn hand_out_a_recorded_cloud_transcode_without_transcoding() {
    if !listening(9000) {
        return;
    }
    run(false, &[], async |_app| {
        let processes = fake_ffmpeg(0);
        let song = create!(Song::factory() { storage: SongStorageType::S3, path: "s3://bucket/key.flac" })
            .await
            .unwrap();
        create!(Transcode::factory() { song: &song, location: "transcodes/128/some-ulid.m4a", bit_rate: 128 })
            .await
            .unwrap();

        let location = TranscodingStrategy::Cloud
            .get_transcode_location(&song, 128, None)
            .await
            .unwrap();

        assert!(presigned_for(&location, "transcodes/128/some-ulid.m4a"), "{location}");
        assert!(!transcodes_ran(&processes));
    })
    .await;
}

#[laravel::test]
async fn transcode_a_cloud_song_from_a_local_copy_without_fetching_it() {
    if !listening(9000) {
        return;
    }
    run(false, &[], async |_app| {
        let processes = fake_ffmpeg(0);
        // Nothing is at this key, so fetching it would fail.
        let song = create!(Song::factory() { storage: SongStorageType::S3, path: format!("s3://koel/{}", unique("missing.flac")) })
            .await
            .unwrap();
        let local_copy = artifact_path(Some("upload/song.flac"), true).unwrap();
        std::fs::copy(FLAC, &local_copy).unwrap();

        TranscodingStrategy::Cloud
            .get_transcode_location(&song, 128, Some(&local_copy))
            .await
            .unwrap();

        assert_eq!(transcoded_input(&processes), local_copy.to_string_lossy());
        assert!(local_copy.exists(), "the caller's copy stays");
        assert_eq!(transcode_count().await, 1);
    })
    .await;
}

#[laravel::test]
async fn record_no_cloud_transcode_when_its_upload_fails() {
    if !listening(9000) {
        return;
    }
    run(false, &[("AWS_BUCKET", "koel-no-such-bucket")], async |_app| {
        let _processes = fake_ffmpeg(0);
        let song = create!(Song::factory() { storage: SongStorageType::S3, path: "s3://koel-no-such-bucket/key.flac" })
            .await
            .unwrap();
        let ulid = Ulid::freeze(None);

        let result = TranscodingStrategy::Cloud
            .get_transcode_location(&song, 128, Some(Path::new(FLAC)))
            .await;

        assert!(result.is_err());
        assert_eq!(transcode_count().await, 0);
        assert!(!artifact(&format!("tmp/{ulid}.m4a")).exists());
    })
    .await;
}

#[laravel::test]
async fn stream_a_transcoded_s3_flac_with_the_real_ffmpeg() {
    if !listening(9000) || !Path::new("/usr/bin/ffmpeg").exists() {
        return;
    }
    run(false, &[("FFMPEG_PATH", "/usr/bin/ffmpeg")], async |app| {
        let (song, _) = song_on_s3(FLAC, "song.flac").await;
        let token = audio_token().await;

        let response = app
            .get(format!("/play/{}?t={token}", song.id))
            .await;

        response.assert_status(302);
        let location = response.header("location").unwrap().to_owned();
        let transcode = the_transcode(&song).await;
        assert!(transcode.location.starts_with("transcodes/128/"));
        assert!(presigned_for(&location, &transcode.location), "{location}");
        let body = client::get(&location).await.unwrap();
        assert_eq!(&body.bytes()[4..8], b"ftyp", "an MP4 container");
        assert_eq!(transcode.file_size, Some(body.bytes().len() as i64));

        // The next request reuses the transcode.
        let again = app
            .get(format!("/play/{}?t={token}", song.id))
            .await;
        again.assert_status(302);
        assert_eq!(transcode_count().await, 1);
    })
    .await;
}

// RemoteDiskTranscodingStrategyTest, on SFTP

/// A song on SFTP whose remote file holds `file`'s bytes, and its remote path.
async fn song_on_sftp(file: &str, name: &str) -> (Song, String) {
    let path = unique(name);
    SftpStorage::new()
        .disk()
        .put(&path, std::fs::read(file).unwrap())
        .await
        .unwrap();
    let song = create!(Song::factory() {
        storage: SongStorageType::Sftp,
        path: format!("sftp://{path}"),
        mime_type: "audio/mpeg",
    })
    .await
    .unwrap();

    (song, path)
}

#[laravel::test]
async fn transcode_a_remote_disk_song_from_a_downloaded_copy() {
    if !listening(2022) {
        return;
    }
    run(false, &[], async |_app| {
        let processes = fake_ffmpeg(0);
        let (song, _) = song_on_sftp(FLAC, "song.flac").await;
        let ulid = Ulid::freeze(None);
        let destination = artifact(&format!("transcodes/128/{ulid}.m4a"));

        let location = TranscodingStrategy::RemoteDisk(SongStorageType::Sftp)
            .get_transcode_location(&song, 128, None)
            .await
            .unwrap();

        assert_eq!(location, destination.to_string_lossy());
        let downloaded = artifact(&format!("tmp/{ulid}_song.flac"));
        assert_eq!(transcoded_input(&processes), downloaded.to_string_lossy());
        assert!(!downloaded.exists(), "the downloaded copy is deleted");
        assert_eq!(std::fs::read(&destination).unwrap(), TRANSCODED);
        let transcode = the_transcode(&song).await;
        assert_eq!(transcode.location, location);
        assert_eq!(transcode.hash, TRANSCODED_MD5);
        assert_eq!(transcode.file_size, Some(TRANSCODED.len() as i64));
    })
    .await;
}

#[laravel::test]
async fn hand_out_a_valid_remote_disk_transcode_without_transcoding() {
    run(false, &[], async |_app| {
        let processes = fake_ffmpeg(0);
        let song = create!(Song::factory() { storage: SongStorageType::Sftp, path: "sftp://remote/song.flac", mtime: 0 })
            .await
            .unwrap();
        let size = std::fs::metadata(BLANK).unwrap().len() as i64;
        create!(Transcode::factory() { song: &song, location: BLANK, bit_rate: 128, file_size: size })
            .await
            .unwrap();

        let location = TranscodingStrategy::RemoteDisk(SongStorageType::Sftp)
            .get_transcode_location(&song, 128, None)
            .await
            .unwrap();

        assert_eq!(location, BLANK);
        assert!(!transcodes_ran(&processes));
    })
    .await;
}

#[laravel::test]
async fn retranscode_a_remote_disk_song_whose_transcode_is_invalid() {
    if !listening(2022) {
        return;
    }
    run(false, &[], async |_app| {
        let _processes = fake_ffmpeg(0);
        let (song, _) = song_on_sftp(FLAC, "song.flac").await;
        let stale = artifact_path(Some("transcodes/128/stale.m4a"), true).unwrap();
        std::fs::write(&stale, b"stale").unwrap();
        create!(Transcode::factory() { song: &song, location: stale.to_string_lossy(), bit_rate: 128, file_size: 1_024 })
            .await
            .unwrap();
        let ulid = Ulid::freeze(None);

        TranscodingStrategy::RemoteDisk(SongStorageType::Sftp)
            .get_transcode_location(&song, 128, None)
            .await
            .unwrap();

        assert!(!stale.exists(), "the invalid transcode's file is deleted");
        assert_eq!(
            the_transcode(&song).await.location,
            artifact(&format!("transcodes/128/{ulid}.m4a")).to_string_lossy()
        );
        assert_eq!(transcode_count().await, 1);
    })
    .await;
}

#[laravel::test]
async fn transcode_a_remote_disk_song_from_a_local_copy_and_leave_it_to_the_caller() {
    run(false, &[], async |_app| {
        let processes = fake_ffmpeg(0);
        // Nothing is at this remote path, so fetching the song would fail.
        let song = create!(Song::factory() { storage: SongStorageType::Sftp, path: "sftp://remote/song.flac" })
            .await
            .unwrap();
        let local_copy = artifact_path(Some("upload/song.flac"), true).unwrap();
        std::fs::copy(FLAC, &local_copy).unwrap();

        TranscodingStrategy::RemoteDisk(SongStorageType::Sftp)
            .get_transcode_location(&song, 128, Some(&local_copy))
            .await
            .unwrap();

        assert_eq!(transcoded_input(&processes), local_copy.to_string_lossy());
        assert!(local_copy.exists());
    })
    .await;
}

#[laravel::test]
async fn leave_nothing_behind_when_a_remote_disk_transcode_fails() {
    if !listening(2022) {
        return;
    }
    run(false, &[], async |_app| {
        let _processes = fake_ffmpeg(1);
        let (song, _) = song_on_sftp(FLAC, "song.flac").await;
        let ulid = Ulid::freeze(None);

        let result = TranscodingStrategy::RemoteDisk(SongStorageType::Sftp)
            .get_transcode_location(&song, 128, None)
            .await;

        assert!(result.is_err());
        assert!(!artifact(&format!("transcodes/128/{ulid}.m4a")).exists());
        assert!(!artifact(&format!("tmp/{ulid}_song.flac")).exists());
        assert_eq!(transcode_count().await, 0);
    })
    .await;
}

#[laravel::test]
async fn delete_remote_disk_transcodes_only_for_their_own_storage() {
    run(false, &[], async |_app| {
        let file = artifact_path(Some("transcodes/128/old.m4a"), true).unwrap();
        std::fs::write(&file, b"old").unwrap();
        let strategy = TranscodingStrategy::RemoteDisk(SongStorageType::Sftp);

        assert!(
            strategy
                .delete_transcode_file(&file.to_string_lossy(), SongStorageType::WebDav)
                .await
                .is_err()
        );
        assert!(file.exists());
        strategy
            .delete_transcode_file(&file.to_string_lossy(), SongStorageType::Sftp)
            .await
            .unwrap();
        assert!(!file.exists());
    })
    .await;
}

// RemoteDiskStreamerAdapterTest

#[laravel::test]
async fn refuse_to_stream_a_remote_disk_song_without_koel_plus() {
    if !listening(2022) {
        return;
    }
    run(true, &[], async |app| {
        let (song, _) = song_on_sftp(FULL_MP3, "song.mp3").await;
        let token = audio_token().await;

        app
            .get(format!("/play/{}?t={token}", song.id))
            .await
            .assert_server_error();

        assert!(tmp_files().is_empty(), "nothing was copied: {:?}", tmp_files());
    })
    .await;
}

/// Plays `song`, on SFTP or WebDAV and holding full.mp3, in full and as a range, and checks that its
/// one local copy stays for later requests.
async fn stream_from_remote_disk(app: &Application, song: Song) {
    let token = audio_token().await;
    let bytes = std::fs::read(FULL_MP3).unwrap();

    let whole = app.get(format!("/play/{}?t={token}", song.id)).await;
    whole.assert_ok().assert_header("content-length", &bytes.len().to_string());
    assert_eq!(whole.text(), String::from_utf8_lossy(&bytes));

    let range = app
        .get(format!("/play/{}?t={token}", song.id))
        .header("range", "bytes=0-1")
        .await;
    range
        .assert_status(206)
        .assert_header("content-range", &format!("bytes 0-1/{}", bytes.len()));

    let copies: Vec<String> = tmp_files()
        .into_iter()
        .filter(|name| name.starts_with("stream_") && name.ends_with("_song.mp3"))
        .collect();
    assert_eq!(copies.len(), 1, "one reusable local copy: {:?}", tmp_files());
}

#[laravel::test]
async fn stream_an_sftp_song_from_a_local_copy_kept_for_later_requests() {
    if !listening(2022) {
        return;
    }
    run(false, &[], async |app| {
        let (song, _) = song_on_sftp(FULL_MP3, "song.mp3").await;

        stream_from_remote_disk(app, song).await;
    })
    .await;
}

#[laravel::test]
async fn stream_a_webdav_song_from_a_local_copy_kept_for_later_requests() {
    if !listening(8300) {
        return;
    }
    run(false, &[], async |app| {
        let path = unique("song.mp3");
        WebDavStorage::new()
            .disk()
            .put(&path, std::fs::read(FULL_MP3).unwrap())
            .await
            .unwrap();
        let song = create!(Song::factory() {
            storage: SongStorageType::WebDav,
            path: format!("webdav://{path}"),
            mime_type: "audio/mpeg",
        })
        .await
        .unwrap();

        stream_from_remote_disk(app, song).await;
    })
    .await;
}
