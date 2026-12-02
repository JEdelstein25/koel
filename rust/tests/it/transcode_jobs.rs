//! The transcode jobs, transcode-on-scan and `koel:create-song-previews` (#45). Ports
//! tests/Unit/Jobs/TranscodeSongJobTest.php, CreateSongPreviewJobTest.php,
//! DeleteTranscodeFilesJobTest.php, tests/Unit/Services/Transcoding/TranscodeOnScanTest.php and
//! tests/Feature/Commands/CreateSongPreviewsCommandTest.php. PHP's tests mock the strategies and
//! the Dispatcher; these run the real strategies with a fake ffmpeg and check the rows, the ffmpeg
//! runs and the queue. Plus previews the Rust command made, which PHP's embed stream reuses.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use app::enums::{Edition, SongStorageType};
use app::helpers::{TestableIdentifier, Ulid};
use app::jobs::{self, CreateSongPreview, DeleteTranscodeFiles, TranscodeSong, transcode_job_timeout};
use app::models::{Song, Transcode};
use app::services::license::LicenseStatus;
use app::services::transcoding::{TranscodeFileInfo, TranscodeOnScan};
use app::testing::SharedDatabase;
use laravel::http::client;
use laravel::db::col;
use laravel::model::create;
use laravel::process::{self, Invocation, ProcessFake};
use laravel::queue::{self, Job};
use laravel::testing::prelude::*;

/// `Streamer::shouldTranscode` needs an executable ffmpeg, which CI doesn't install; the tests
/// fake every process, so any executable will do.
const ANY_EXECUTABLE: &str = "/bin/sh";

const FLAC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/songs/full-vorbis-comments.flac");

fn arguments(process: &Invocation) -> Vec<String> {
    process
        .arguments()
        .iter()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect()
}

/// An ffmpeg without libfdk_aac that writes a few bytes to its last argument, and fails for
/// sources whose path contains `missing`.
fn fake_ffmpeg() -> ProcessFake {
    process::fake()
        .with("*-encoders", "")
        .with("*missing*", process::result().error_output("No such file").exit_code(1))
        .with("*", |process: &Invocation| {
            let destination = arguments(process).pop().expect("a destination");
            std::fs::write(destination, b"not really an m4a").expect("the fake transcode is written");
            process::result()
        })
}

/// The transcodes ffmpeg made from `source`.
fn transcoded_from(processes: &ProcessFake, source: &str) -> usize {
    processes
        .ran()
        .iter()
        .filter(|process| arguments(process).windows(2).any(|pair| pair[0] == "-i" && pair[1] == source))
        .count()
}

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

/// Jobs are queued rather than run now, as koel's Dispatcher does with a queue and broadcasting.
fn queueing() -> Application {
    app::testing::configure()
        .with_envs([
            ("QUEUE_CONNECTION", "database"),
            ("BROADCAST_CONNECTION", "reverb"),
            ("FFMPEG_PATH", ANY_EXECUTABLE),
            ("REVERB_APP_ID", "koel"),
            ("REVERB_APP_KEY", "koel-reverb-key"),
            ("REVERB_APP_SECRET", "koel-reverb-secret"),
        ])
        .create()
}

/// Factories queue album cover jobs, so only these two are checked.
fn assert_no_transcode_jobs(queue: &queue::QueueFake) {
    queue.assert_not_pushed::<TranscodeSong>();
    queue.assert_not_pushed::<CreateSongPreview>();
}

async fn previews_of(song: &Song) -> laravel::Result<Vec<Transcode>> {
    Transcode::query()
        .filter(col("song_id").eq(song.id.to_string()))
        .filter(col("is_preview").eq(true))
        .get()
        .await
}

// TranscodeSongJobTest

#[laravel::test]
async fn transcode_the_song_through_its_storage_strategy(_app: Application) -> laravel::Result<()> {
    let processes = fake_ffmpeg();
    let song = create!(Song::factory() { path: "/music/song.flac", storage: SongStorageType::Local }).await?;

    queue::dispatch_sync(TranscodeSong {
        song: song.clone(),
        bit_rate: 256,
    })
    .await?;

    let transcode = Transcode::query().first().await?.expect("a transcode");
    assert_eq!(transcode.song_id, song.id);
    assert_eq!(transcode.bit_rate, 256);
    assert!(!transcode.is_preview);
    assert_eq!(transcoded_from(&processes, "/music/song.flac"), 1);
    Ok(())
}

#[test]
fn outlast_the_longest_allowed_transcode() {
    assert_eq!(transcode_job_timeout(300), Some(330));
    assert_eq!(transcode_job_timeout(1), Some(31));
    assert_eq!(transcode_job_timeout(0), None);
}

fn transcode_timeout_of(seconds: &'static str) -> Application {
    app::testing::configure().with_env("TRANSCODE_TIMEOUT", seconds).create()
}

fn transcode_timeout_300() -> Application {
    transcode_timeout_of("300")
}

fn transcode_timeout_0() -> Application {
    transcode_timeout_of("0")
}

#[laravel::test(app = transcode_timeout_300)]
async fn give_the_worker_the_jobs_timeout(_app: Application) {
    for options in [TranscodeSong::options(), CreateSongPreview::options()] {
        assert_eq!(options.timeout.map(Duration::from), Some(Duration::from_secs(330)));
        assert!(options.fail_when_missing_models);
    }
}

#[laravel::test(app = transcode_timeout_0)]
async fn give_the_worker_no_real_limit_when_transcodes_have_none(_app: Application) {
    for options in [TranscodeSong::options(), CreateSongPreview::options()] {
        let timeout = options.timeout.map(Duration::from).expect("a timeout");
        assert!(timeout > Duration::from_secs(50 * 365 * 24 * 60 * 60), "{timeout:?}");
    }
}

// CreateSongPreviewJobTest

#[laravel::test]
async fn create_the_preview_through_the_songs_storage_strategy(_app: Application) -> laravel::Result<()> {
    let processes = fake_ffmpeg();
    let song = create!(Song::factory() { path: "/music/song.mp3", length: 300.0 }).await?;

    queue::dispatch_sync(CreateSongPreview { song: song.clone() }).await?;

    let previews = previews_of(&song).await?;
    assert_eq!(previews.len(), 1);
    assert_eq!(previews[0].bit_rate, 64);
    assert_eq!(transcoded_from(&processes, "/music/song.mp3"), 1);
    Ok(())
}

// DeleteTranscodeFilesJobTest

fn on_s3() -> Application {
    app::testing::configure()
        .with_envs([
            ("AWS_ACCESS_KEY_ID", "koel"),
            ("AWS_SECRET_ACCESS_KEY", "koel-secret"),
            ("AWS_REGION", "us-east-1"),
            ("AWS_BUCKET", "koel"),
            ("AWS_ENDPOINT", "http://127.0.0.1:9000"),
            ("AWS_USE_PATH_STYLE_ENDPOINT", "true"),
            ("FFMPEG_PATH", ANY_EXECUTABLE),
        ])
        .create()
}

#[laravel::test(app = on_s3)]
async fn delete_each_file_through_its_storage_strategy(_app: Application) -> laravel::Result<()> {
    let s3_up = std::net::TcpStream::connect("127.0.0.1:9000").is_ok();
    let directory = tempfile::TempDir::new()?;
    let local = directory.path().join("transcode.m4a");
    std::fs::write(&local, "transcode")?;
    let key = format!("transcodes/128/rust-job-{}.m4a", Ulid::generate());
    if s3_up {
        laravel::storage::disk("s3")?.put(&key, "transcode").await?;
    }
    // Dropbox can't be reached: that file is logged and the others are still deleted.
    let http = client::fake().with("*", client::response().status(500)).prevent_stray_requests();

    queue::dispatch_sync(DeleteTranscodeFiles {
        files: vec![
            TranscodeFileInfo {
                location: "transcodes/128/dropbox.m4a".into(),
                storage: SongStorageType::Dropbox,
            },
            TranscodeFileInfo {
                location: local.to_string_lossy().into_owned(),
                storage: SongStorageType::Local,
            },
            TranscodeFileInfo {
                location: key.clone(),
                storage: SongStorageType::S3,
            },
        ],
    })
    .await?;

    assert!(!local.exists());
    if s3_up {
        assert!(!laravel::storage::disk("s3")?.exists(&key).await?);
    }
    http.assert_sent(|request| request.url().contains("dropbox"));
    Ok(())
}

#[laravel::test(app = queueing)]
async fn sections_queue_transcode_deletions_through_the_dispatcher(_app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let files = vec![TranscodeFileInfo {
        location: "/transcodes/a.m4a".into(),
        storage: SongStorageType::Local,
    }];

    jobs::dispatch(DeleteTranscodeFiles { files: files.clone() }).await?;

    queue.assert_pushed_where::<DeleteTranscodeFiles>(|job| job.files == files);
    Ok(())
}

// TranscodeOnScanTest. PHP's tests turn TRANSCODE_FLAC on, Rust's default.

async fn flac_song(storage: SongStorageType) -> laravel::Result<Song> {
    create!(Song::factory() { mime_type: "audio/flac", storage: storage, path: "/music/song.flac", length: 300.0 }).await
}

fn transcode_on_scan(transcodes_temporary_copy: bool) -> TranscodeOnScan {
    TranscodeOnScan {
        transcodes_temporary_copy,
        enabled: true,
        previews_enabled: false,
        bit_rate: 256,
    }
}

#[laravel::test(app = on_s3)]
async fn transcode_a_temporary_copy_on_the_spot(app: Application) -> laravel::Result<()> {
    plus(&app);
    let processes = fake_ffmpeg();
    let queue = queue::fake();
    let song = flac_song(SongStorageType::S3).await?;

    transcode_on_scan(true)
        .transcode_song_if_needed(&song, Path::new("/tmp/upload/song.flac"))
        .await;

    assert_eq!(transcoded_from(&processes, "/tmp/upload/song.flac"), 1);
    assert_no_transcode_jobs(&queue);
    if std::net::TcpStream::connect("127.0.0.1:9000").is_ok() {
        let transcode = Transcode::query().first().await?.expect("the uploaded transcode");
        assert_eq!(transcode.bit_rate, 256);
        assert!(transcode.location.starts_with("transcodes/256/"), "{}", transcode.location);
        laravel::storage::disk("s3")?.delete(&transcode.location).await?;
    }
    Ok(())
}

#[laravel::test(app = queueing)]
async fn leave_a_file_that_stays_on_disk_to_a_job(_app: Application) -> laravel::Result<()> {
    let processes = fake_ffmpeg();
    let queue = queue::fake();
    let song = flac_song(SongStorageType::Local).await?;

    transcode_on_scan(false)
        .transcode_song_if_needed(&song, Path::new("/music/song.flac"))
        .await;

    queue.assert_pushed_times::<TranscodeSong>(1);
    queue.assert_pushed_where::<TranscodeSong>(|job| job.song.id == song.id && job.bit_rate == 256);
    queue.assert_pushed_where::<TranscodeSong>(|job| job.queue() == "koel-rust");
    queue.assert_not_pushed::<CreateSongPreview>();
    assert!(processes.ran().is_empty());
    Ok(())
}

#[laravel::test(app = queueing)]
async fn do_nothing_when_turned_off(_app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let song = flac_song(SongStorageType::Local).await?;

    TranscodeOnScan {
        enabled: false,
        ..transcode_on_scan(false)
    }
    .transcode_song_if_needed(&song, Path::new("/music/song.flac"))
    .await;

    assert_no_transcode_jobs(&queue);
    Ok(())
}

#[laravel::test(app = queueing)]
async fn do_nothing_for_a_song_that_needs_no_transcoding(_app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let song = create!(Song::factory() { mime_type: "audio/mpeg", storage: SongStorageType::Local }).await?;

    transcode_on_scan(false)
        .transcode_song_if_needed(&song, Path::new("/music/song.mp3"))
        .await;

    assert_no_transcode_jobs(&queue);
    Ok(())
}

#[laravel::test(app = on_s3)]
async fn keep_the_scan_going_when_the_transcode_fails(app: Application) -> laravel::Result<()> {
    plus(&app);
    let processes = fake_ffmpeg();
    let song = flac_song(SongStorageType::S3).await?;

    transcode_on_scan(true)
        .transcode_song_if_needed(&song, Path::new("/tmp/missing/song.flac"))
        .await;

    assert_eq!(transcoded_from(&processes, "/tmp/missing/song.flac"), 1);
    assert!(Transcode::query().first().await?.is_none());
    Ok(())
}

fn with_any_ffmpeg() -> Application {
    app::testing::configure().with_env("FFMPEG_PATH", ANY_EXECUTABLE).create()
}

/// Without a queue, the Dispatcher runs the job now; its failure stays inside.
#[laravel::test(app = with_any_ffmpeg)]
async fn keep_the_scan_going_when_an_inline_job_fails(_app: Application) -> laravel::Result<()> {
    assert!(!jobs::should_queue());
    let processes = fake_ffmpeg();
    let song = create!(Song::factory() { mime_type: "audio/flac", path: "/music/missing.flac" }).await?;

    transcode_on_scan(false)
        .transcode_song_if_needed(&song, Path::new("/music/missing.flac"))
        .await;

    assert_eq!(transcoded_from(&processes, "/music/missing.flac"), 1);
    assert!(Transcode::query().first().await?.is_none());
    Ok(())
}

#[laravel::test(app = on_s3)]
async fn create_a_preview_from_a_temporary_copy_on_the_spot(app: Application) -> laravel::Result<()> {
    plus(&app);
    let processes = fake_ffmpeg();
    let queue = queue::fake();
    let song = create!(Song::factory() {
        mime_type: "audio/mpeg",
        storage: SongStorageType::S3,
        path: "s3://koel/song.mp3",
        length: 300.0,
    })
    .await?;

    TranscodeOnScan {
        enabled: false,
        previews_enabled: true,
        ..transcode_on_scan(true)
    }
    .transcode_song_if_needed(&song, Path::new("/tmp/upload/song.mp3"))
    .await;

    let runs = processes.ran();
    let preview = runs
        .iter()
        .find(|process| arguments(process).contains(&"/tmp/upload/song.mp3".to_owned()))
        .expect("a preview transcode of the temporary copy");
    assert!(arguments(preview).starts_with(&["-nostdin".into(), "-ss".into(), "100".into(), "-t".into(), "30".into()]));
    assert_no_transcode_jobs(&queue);
    if std::net::TcpStream::connect("127.0.0.1:9000").is_ok() {
        let previews = previews_of(&song).await?;
        assert_eq!(previews.len(), 1);
        assert!(previews[0].location.starts_with("transcodes/64/"), "{}", previews[0].location);
        laravel::storage::disk("s3")?.delete(&previews[0].location).await?;
    }
    Ok(())
}

#[laravel::test(app = queueing)]
async fn leave_the_preview_of_a_file_that_stays_on_disk_to_a_job(_app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let song = create!(Song::factory() { mime_type: "audio/mpeg", storage: SongStorageType::Local }).await?;

    TranscodeOnScan {
        previews_enabled: true,
        ..transcode_on_scan(false)
    }
    .transcode_song_if_needed(&song, Path::new("/music/song.mp3"))
    .await;

    queue.assert_pushed_times::<CreateSongPreview>(1);
    queue.assert_pushed_where::<CreateSongPreview>(|job| job.song.id == song.id);
    queue.assert_not_pushed::<TranscodeSong>();
    Ok(())
}

#[laravel::test(app = queueing)]
async fn create_no_preview_of_a_podcast_episode(_app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let episode = Song::factory().as_episode().create().await?;

    TranscodeOnScan {
        enabled: false,
        previews_enabled: true,
        ..transcode_on_scan(false)
    }
    .transcode_song_if_needed(&episode, Path::new("/tmp/episode.mp3"))
    .await;

    assert_no_transcode_jobs(&queue);
    Ok(())
}

fn previews_on_scan() -> Application {
    app::testing::configure()
        .with_envs([
            ("TRANSCODE_ON_SCAN", "true"),
            ("PREVIEWS_ON_SCAN", "true"),
            ("QUEUE_CONNECTION", "database"),
            ("BROADCAST_CONNECTION", "reverb"),
            ("FFMPEG_PATH", ANY_EXECUTABLE),
            ("REVERB_APP_ID", "koel"),
            ("REVERB_APP_KEY", "koel-reverb-key"),
            ("REVERB_APP_SECRET", "koel-reverb-secret"),
        ])
        .create()
}

/// The scan calls it for each song it writes, with the settings from the environment.
#[laravel::test(app = previews_on_scan)]
async fn the_scan_queues_the_transcode_and_preview(app: Application) -> laravel::Result<()> {
    let media = tempfile::TempDir::new()?;
    std::fs::copy(FLAC, media.path().join("song.flac"))?;
    app::models::Setting::set("media_path", media.path().to_string_lossy(), None).await?;
    app::models::User::factory().admin().create().await?;
    let _images = laravel::storage::fake("images").unwrap();
    let queue = queue::fake();

    app.command("koel:scan").await.assert_successful();

    let song = Song::query().filter(col("path").like("%song.flac")).first().await?.expect("the scanned song");
    queue.assert_pushed_where::<TranscodeSong>(|job| job.song.id == song.id && job.bit_rate == 128);
    queue.assert_pushed_where::<CreateSongPreview>(|job| job.song.id == song.id);
    Ok(())
}

// CreateSongPreviewsCommandTest

fn row<'a>(output: &'a str, result: &str) -> &'a str {
    output
        .lines()
        .find(|line| line.contains(result))
        .unwrap_or_else(|| panic!("no {result} row in {output}"))
}

async fn songs_for_the_command() -> laravel::Result<()> {
    for path in ["/music/a.mp3", "/music/b.mp3", "/music/missing.mp3"] {
        create!(Song::factory() { path: path, length: 300.0 }).await?;
    }
    Song::factory().as_episode().create().await?;
    create!(Song::factory() { storage: SongStorageType::S3, path: "s3://koel/song.mp3" }).await?;
    let with_preview = create!(Song::factory() { path: "/music/with-preview.mp3" }).await?;
    create!(Transcode::factory().as_preview() { song: &with_preview }).await?;
    let with_transcode = create!(Song::factory() { path: "/music/with-transcode.mp3", length: 300.0 }).await?;
    create!(Transcode::factory() { song: &with_transcode }).await?;

    Ok(())
}

/// Without a queue, the previews are made now; the one whose transcode fails is counted.
#[laravel::test]
async fn create_previews_for_songs_without_one(app: Application) -> laravel::Result<()> {
    let processes = fake_ffmpeg();
    songs_for_the_command().await?;

    let output = app.command("koel:create-song-previews").await;
    output.assert_successful();

    let text = output.output();
    assert!(row(text, "Created or queued").contains(" 3 "), "{text}");
    assert!(row(text, "Failed").contains(" 1 "), "{text}");
    assert!(row(text, "Skipped (storage needs Koel Plus)").contains(" 1 "), "{text}");
    assert!(text.contains(" 5/5 [============================] 100%"), "{text}");
    for path in ["/music/a.mp3", "/music/b.mp3", "/music/with-transcode.mp3"] {
        assert_eq!(transcoded_from(&processes, path), 1, "{path}");
    }
    assert_eq!(
        Transcode::query().filter(col("is_preview").eq(true)).count().await?,
        4,
        "three new previews beside the existing one"
    );
    Ok(())
}

#[laravel::test(app = queueing)]
async fn queue_previews_for_songs_without_one(app: Application) -> laravel::Result<()> {
    songs_for_the_command().await?;
    let queue = queue::fake();

    let output = app.command("koel:create-song-previews").await;
    output.assert_successful();

    let text = output.output();
    assert!(row(text, "Created or queued").contains(" 4 "), "{text}");
    assert!(row(text, "Failed").contains(" 0 "), "{text}");
    assert!(row(text, "Skipped (storage needs Koel Plus)").contains(" 1 "), "{text}");
    queue.assert_pushed_times::<CreateSongPreview>(4);
    Ok(())
}

#[laravel::test]
async fn do_nothing_when_every_song_has_a_preview(app: Application) -> laravel::Result<()> {
    Transcode::factory().as_preview().create().await?;
    let processes = fake_ffmpeg();

    app.command("koel:create-song-previews")
        .await
        .assert_successful()
        .assert_output_contains("Every song already has a preview.");

    assert!(processes.ran().is_empty());
    Ok(())
}

/// Previews the Rust command makes with the real ffmpeg are what PHP's embed stream
/// (`PreviewStreamerAdapter`, through `LocalTranscodingStrategy::getPreviewLocation`) serves,
/// without transcoding again.
#[laravel::test]
async fn php_serves_previews_the_rust_command_made() -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_song_previews") else {
        return Ok(());
    };
    if app::helpers::find_ffmpeg_path().is_none() {
        return Ok(());
    }
    let artifacts = std::env::temp_dir().join(format!("koel-song-previews-{}", Ulid::generate()));
    let rust = shared
        .configure()
        .with_env("ARTIFACTS_PATH", artifacts.to_str().unwrap())
        .create();

    let (song_id, location) = rust
        .scope(async || {
            let song = Song::query().first().await?.expect("a song");
            let mtime = laravel::now().timestamp().as_second() - 60;
            laravel::db::table("songs")
                .filter(col("id").eq(song.id.to_string()))
                .update(laravel::db::values! { path: FLAC, mtime: mtime, length: 10.0 })
                .await?;

            rust.command("koel:create-song-previews").await.assert_successful();

            let song = Song::find_or_fail(song.id.clone()).await?;
            let previews = previews_of(&song).await?;
            assert_eq!(previews.len(), 1);
            assert!(Path::new(&previews[0].location).is_file());
            laravel::Result::<(String, String)>::Ok((song.id.to_string(), previews[0].location.clone()))
        })
        .await?;

    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/transcoding/legacy.php");
    let php = shared.php(&script, &[&song_id, "preview"], "");

    assert_eq!(php.trim(), location);
    Ok(())
}
