//! Transcoding. Ports tests/Unit/Services/Transcoding/TranscoderTest.php,
//! TranscodingStrategyFactoryTest.php, tests/Integration/Services/Transcoding/LocalTranscodingStrategyTest.php,
//! tests/Unit/Models/TranscodeTest.php and tests/Unit/Values/Transcoding/PreviewSectionTest.php, plus
//! transcoded streaming through `/play` with the real ffmpeg, and PHP reusing a transcode Rust made.

use std::path::{Path, PathBuf};
use std::time::Duration;

use app::enums::SongStorageType;
use app::helpers::{TestableIdentifier, Ulid, artifact_path};
use app::models::{Song, Transcode, User};
use app::services::token_manager;
use app::services::transcoding::{PreviewSection, Transcoder, TranscodingFailed, TranscodingStrategy};
use app::testing::SharedDatabase;
use laravel::cache;
use laravel::model::create;
use laravel::process::{self, Invocation, ProcessFake};
use laravel::testing::prelude::*;

const BLANK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/songs/blank.mp3");
const FLAC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/songs/full-vorbis-comments.flac");
const AFORMAT: &str = "aformat=sample_rates=7350|8000|11025|12000|16000|22050|24000|32000|44100|48000";

/// What the fake ffmpeg writes as the transcode.
const TRANSCODED: &[u8] = b"not really an m4a";
/// `md5(TRANSCODED)`.
const TRANSCODED_MD5: &str = "e7b83d68794c4cf06bd528d1de4d45f5";

fn arguments(process: &Invocation) -> Vec<String> {
    process
        .arguments()
        .iter()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect()
}

/// An ffmpeg without libfdk_aac that writes [`TRANSCODED`] to its last argument.
fn fake_ffmpeg() -> ProcessFake {
    process::fake().with("*-encoders", "").with("*", |process: &Invocation| {
        let destination = arguments(process).pop().expect("a destination");
        std::fs::write(destination, TRANSCODED).expect("the fake transcode is written");
        process::result()
    })
}

fn starts_with(process: &Invocation, expected: &[&str]) -> bool {
    let arguments = arguments(process);
    arguments.len() >= expected.len() && arguments.iter().zip(expected).all(|(argument, expected)| argument == expected)
}

fn transcodes_of(processes: &ProcessFake) -> usize {
    processes
        .ran()
        .iter()
        .filter(|process| !arguments(process).contains(&"-encoders".to_owned()))
        .count()
}

fn md5_of(bytes: &[u8]) -> String {
    use md5::{Digest, Md5};
    Md5::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn destination(bit_rate: i64, ulid: &str) -> String {
    artifact_path(Some(&format!("transcodes/{bit_rate}/{ulid}.m4a")), false)
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

fn temp_output(name: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!("koel-transcoder-{}", Ulid::generate()));
    directory.join(name)
}

// PreviewSectionTest

#[test]
fn start_a_third_into_the_song_without_running_past_its_end() {
    for (length, start, duration) in [
        (300.0, 100.0, 30.0),
        (36.0, 6.0, 30.0),
        (30.0, 0.0, 30.0),
        (20.0, 0.0, 20.0),
    ] {
        assert_eq!(PreviewSection::make(length), PreviewSection { start, duration }, "{length}");
    }
}

// TranscodingStrategyFactoryTest

#[test]
fn make_the_strategy_of_each_storage() {
    use SongStorageType::*;

    assert_eq!(TranscodingStrategy::make(Local), TranscodingStrategy::Local);
    for storage in [S3, S3Lambda, Dropbox] {
        assert_eq!(TranscodingStrategy::make(storage), TranscodingStrategy::Cloud);
    }
    for storage in [Sftp, WebDav] {
        assert_eq!(TranscodingStrategy::make(storage), TranscodingStrategy::RemoteDisk(storage));
    }
}

// TranscoderTest

#[laravel::test]
async fn transcode(_app: Application) -> laravel::Result<()> {
    let processes = process::fake();
    let output = temp_output("output.m4a");

    Transcoder::new(300, "/usr/bin/ffmpeg", true)
        .transcode("/path/to/song.flac", &output, 128, None)
        .await?;

    assert!(output.parent().unwrap().is_dir());
    let output = output.to_string_lossy();
    processes.assert_ran_times("/usr/bin/ffmpeg -hide_banner -encoders", 1);
    processes.assert_ran_where(|process| {
        process.program() == "/usr/bin/ffmpeg"
            && arguments(process)
                == [
                    "-nostdin",
                    "-i",
                    "/path/to/song.flac",
                    "-vn",
                    "-af",
                    AFORMAT,
                    "-c:a",
                    "aac",
                    "-b:a",
                    "128k",
                    "-aac_coder",
                    "fast",
                    "-threads",
                    "0",
                    "-movflags",
                    "+faststart",
                    "-y",
                    &*output,
                ]
    });
    Ok(())
}

#[laravel::test]
async fn transcode_only_the_preview_section(_app: Application) -> laravel::Result<()> {
    let processes = process::fake();

    Transcoder::new(300, "/usr/bin/ffmpeg", true)
        .transcode("/path/to/song.flac", &temp_output("preview.m4a"), 64, Some(PreviewSection::make(300.0)))
        .await?;
    // A third of an odd length, as PHP's `(string)` of a float writes it.
    Transcoder::new(300, "/usr/bin/ffmpeg", true)
        .transcode("/path/to/song.flac", &temp_output("odd.m4a"), 64, Some(PreviewSection::make(100.0)))
        .await?;

    processes.assert_ran_where(|process| {
        starts_with(process, &["-nostdin", "-ss", "100", "-t", "30", "-i", "/path/to/song.flac"])
    });
    processes.assert_ran_where(|process| starts_with(process, &["-nostdin", "-ss", "33.333333333333", "-t", "30"]));
    Ok(())
}

#[laravel::test]
async fn transcode_without_fast_aac_coder(_app: Application) -> laravel::Result<()> {
    let processes = process::fake();
    let output = temp_output("output.m4a");

    Transcoder::new(300, "/usr/bin/ffmpeg", false)
        .transcode("/path/to/song.aiff", &output, 320, None)
        .await?;

    let output = output.to_string_lossy();
    processes.assert_ran_where(|process| {
        arguments(process)
            == [
                "-nostdin",
                "-i",
                "/path/to/song.aiff",
                "-vn",
                "-af",
                AFORMAT,
                "-c:a",
                "aac",
                "-b:a",
                "320k",
                "-threads",
                "0",
                "-movflags",
                "+faststart",
                "-y",
                &*output,
            ]
    });
    Ok(())
}

#[laravel::test]
async fn throw_on_failure(_app: Application) -> laravel::Result<()> {
    let _processes = process::fake().with(
        "*",
        process::result().error_output("something went wrong").exit_code(1),
    );

    let error = Transcoder::new(300, "/usr/bin/ffmpeg", true)
        .transcode("/path/to/song.flac", &temp_output("output.m4a"), 128, None)
        .await
        .unwrap_err();

    assert!(error.is::<TranscodingFailed>());
    assert_eq!(error.to_string(), "Transcoding failed: something went wrong");
    Ok(())
}

#[laravel::test]
async fn respect_the_configured_timeout_and_disable_it_when_zero(_app: Application) -> laravel::Result<()> {
    let processes = process::fake();

    Transcoder::new(600, "/usr/bin/ffmpeg", true)
        .transcode("/path/to/600.flac", &temp_output("600.m4a"), 128, None)
        .await?;
    Transcoder::new(0, "/usr/bin/ffmpeg", true)
        .transcode("/path/to/0.flac", &temp_output("0.m4a"), 128, None)
        .await?;

    let input = |process: &Invocation| arguments(process).get(2).cloned().unwrap_or_default();
    processes.assert_ran_where(|process| {
        input(process) == "/path/to/600.flac" && process.timeout() == Some(Duration::from_secs(600).into())
    });
    processes.assert_ran_where(|process| input(process) == "/path/to/0.flac" && process.timeout().is_none());
    Ok(())
}

#[laravel::test]
async fn use_fdk_aac_when_ffmpeg_has_it(_app: Application) -> laravel::Result<()> {
    let processes = process::fake()
        .with("*-encoders*", " A....D libfdk_aac           Fraunhofer FDK AAC (codec aac)")
        .with("*", "");

    Transcoder::new(300, "/usr/bin/ffmpeg", true)
        .transcode("/path/to/song.flac", &temp_output("output.m4a"), 256, None)
        .await?;

    processes.assert_ran_where(|process| {
        let arguments = arguments(process);
        arguments.len() == 16 && arguments[6..10] == ["-c:a", "libfdk_aac", "-b:a", "256k"]
    });
    Ok(())
}

#[laravel::test]
async fn ask_ffmpeg_for_its_encoders_only_once(_app: Application) -> laravel::Result<()> {
    let processes = process::fake();

    let transcoder = Transcoder::new(300, "/usr/bin/ffmpeg", true);
    transcoder.transcode("/path/to/one.flac", &temp_output("one.m4a"), 256, None).await?;
    transcoder.transcode("/path/to/two.flac", &temp_output("two.m4a"), 256, None).await?;

    processes.assert_ran_times("/usr/bin/ffmpeg -hide_banner -encoders", 1);
    Ok(())
}

// LocalTranscodingStrategyTest

#[laravel::test]
async fn get_the_transcoded_location(_app: Application) -> laravel::Result<()> {
    assert_eq!(md5_of(TRANSCODED), TRANSCODED_MD5);
    let processes = fake_ffmpeg();
    let song = create!(Song::factory() { path: "/path/to/song.flac" }).await?;
    let ulid = Ulid::freeze(None);
    let destination = destination(128, &ulid);

    let location = TranscodingStrategy::Local.get_transcode_location(&song, 128, None).await?;

    assert_eq!(location, destination);
    let transcode = Transcode::query().first().await?.expect("a transcode");
    assert_eq!(transcode.song_id, song.id);
    assert_eq!(transcode.location, destination);
    assert_eq!(transcode.bit_rate, 128);
    assert!(!transcode.is_preview);
    assert_eq!(transcode.hash, TRANSCODED_MD5);
    assert_eq!(transcode.file_size, Some(TRANSCODED.len() as i64));
    assert!(transcode.created.is_some() && transcode.updated.is_some());
    processes.assert_ran_where(|process| starts_with(process, &["-nostdin", "-i", "/path/to/song.flac"]));
    Ok(())
}

#[laravel::test]
async fn create_a_preview_beside_a_full_transcode_of_the_same_bit_rate(_app: Application) -> laravel::Result<()> {
    let processes = fake_ffmpeg();
    let song = create!(Song::factory() { path: "/path/to/song.flac", length: 300.0 }).await?;
    let full = create!(Transcode::factory() { song: &song, bit_rate: 64 }).await?;
    let ulid = Ulid::freeze(None);

    let location = TranscodingStrategy::Local.get_preview_location(&song, None).await?;

    assert_eq!(location, destination(64, &ulid));
    processes.assert_ran_where(|process| starts_with(process, &["-nostdin", "-ss", "100", "-t", "30"]));
    let preview = Transcode::query().filter(laravel::db::col("is_preview").eq(true)).first().await?;
    assert_eq!(preview.expect("a preview").location, location);
    let full = Transcode::find(full.id.clone()).await?.expect("the full transcode");
    assert!(!full.is_preview);
    assert_ne!(full.location, location);
    Ok(())
}

#[laravel::test]
async fn never_serve_a_preview_as_a_full_transcode(_app: Application) -> laravel::Result<()> {
    let _processes = fake_ffmpeg();
    let song = create!(Song::factory() { path: "/path/to/song.flac" }).await?;
    let preview = create!(Transcode::factory().as_preview() { song: &song, bit_rate: 128, location: BLANK }).await?;
    let ulid = Ulid::freeze(None);

    let location = TranscodingStrategy::Local.get_transcode_location(&song, 128, None).await?;

    assert_eq!(location, destination(128, &ulid));
    let preview = Transcode::find(preview.id.clone()).await?.expect("the preview");
    assert_eq!(preview.location, BLANK);
    Ok(())
}

#[laravel::test]
async fn get_from_the_database_record(_app: Application) -> laravel::Result<()> {
    let processes = process::fake();
    let size = std::fs::metadata(BLANK)?.len() as i64;
    let transcode = create!(Transcode::factory() { location: BLANK, bit_rate: 128, file_size: size }).await?;
    let song = Song::find(transcode.song_id.clone()).await?.expect("the song");

    let location = TranscodingStrategy::Local.get_transcode_location(&song, 128, None).await?;

    assert_eq!(location, BLANK);
    processes.assert_nothing_ran();
    Ok(())
}

#[laravel::test]
async fn retranscode_if_the_record_is_invalid(_app: Application) -> laravel::Result<()> {
    let _processes = fake_ffmpeg();
    let song = create!(Song::factory() { path: "/path/to/song.flac" }).await?;
    let transcode =
        create!(Transcode::factory() { song: &song, location: "/path/to/transcode.m4a", bit_rate: 128 }).await?;
    let ulid = Ulid::freeze(None);

    let location = TranscodingStrategy::Local.get_transcode_location(&song, 128, None).await?;

    assert_eq!(location, destination(128, &ulid));
    let transcode = Transcode::find(transcode.id.clone()).await?.expect("the same row");
    assert_eq!(transcode.location, location);
    assert_eq!(transcode.hash, TRANSCODED_MD5);
    assert_eq!(Transcode::query().count().await?, 1);
    Ok(())
}

#[laravel::test]
async fn retranscode_if_the_file_size_differs_from_the_record(_app: Application) -> laravel::Result<()> {
    let _processes = fake_ffmpeg();
    let song = create!(Song::factory() { path: "/path/to/song.flac" }).await?;
    let stale = temp_output("stale.m4a");
    std::fs::create_dir_all(stale.parent().unwrap())?;
    std::fs::write(&stale, [0; 512])?;
    create!(Transcode::factory() {
        song: &song,
        location: stale.to_string_lossy().into_owned(),
        bit_rate: 128,
        file_size: 1_024,
    })
    .await?;
    let ulid = Ulid::freeze(None);

    let location = TranscodingStrategy::Local.get_transcode_location(&song, 128, None).await?;

    assert_eq!(location, destination(128, &ulid));
    assert!(!stale.exists(), "the stale transcode is deleted");
    Ok(())
}

#[laravel::test]
async fn transcode_once_for_requests_that_arrive_together(_app: Application) -> laravel::Result<()> {
    let processes = fake_ffmpeg();
    let song = create!(Song::factory() { path: "/path/to/song.flac" }).await?;

    let strategy = TranscodingStrategy::Local;
    let (first, second) = laravel::task::try_join!(
        strategy.get_transcode_location(&song, 128, None),
        strategy.get_transcode_location(&song, 128, None),
    )?;

    assert_eq!(first, second);
    assert_eq!(transcodes_of(&processes), 1);
    // The lock is released afterwards.
    let lock_key = app::helpers::cache_key(&[&"transcode", &song.id, &128]);
    assert!(cache::lock(&lock_key, 10.seconds())?.acquire().await?);
    Ok(())
}

#[laravel::test]
async fn never_transcode_without_the_lock(_app: Application) -> laravel::Result<()> {
    let processes = fake_ffmpeg();
    let song = create!(Song::factory() { path: "/path/to/song.flac" }).await?;
    let lock_key = app::helpers::cache_key(&[&"transcode", &song.id, &128]);
    assert!(cache::lock(&lock_key, 600.seconds())?.acquire().await?);

    // It waits up to a minute for the lock; two seconds of that show it doesn't transcode meanwhile.
    let waiting = laravel::task::timeout(
        2.seconds(),
        TranscodingStrategy::Local.get_transcode_location(&song, 128, None),
    )
    .await;

    assert!(waiting.is_err(), "still waiting for the lock");
    processes.assert_nothing_ran();
    Ok(())
}

#[laravel::test]
async fn refuse_the_strategies_rust_lacks(_app: Application) -> laravel::Result<()> {
    let processes = process::fake();
    let song = create!(Song::factory() { storage: SongStorageType::S3, path: "s3://koel/song.flac" }).await?;

    assert!(TranscodingStrategy::Cloud.get_transcode_location(&song, 128, None).await.is_err());
    processes.assert_nothing_ran();
    Ok(())
}

// TranscodeTest

#[laravel::test]
async fn become_invalid_once_its_source_file_changes(_app: Application) -> laravel::Result<()> {
    let now = laravel::now().timestamp().as_second();
    let mut song = create!(Song::factory() { mtime: now - 86_400 }).await?;
    let transcode = create!(Transcode::factory() {
        song: &song,
        location: BLANK,
        file_size: std::fs::metadata(BLANK)?.len() as i64,
    })
    .await?;

    assert!(transcode.is_valid(&song));

    song.mtime = now + 60;
    assert!(!transcode.is_valid(&song));
    Ok(())
}

// Transcoded streaming with the real ffmpeg.

fn with_ffmpeg() -> Application {
    let artifacts = std::env::temp_dir().join(format!("koel-transcoding-{}", Ulid::generate()));

    app::testing::configure()
        .with_env("ARTIFACTS_PATH", artifacts.to_str().unwrap())
        .create()
}

fn ffmpeg_duration(path: &Path) -> f64 {
    let output = std::process::Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"])
        .arg(path)
        .output()
        .expect("ffprobe runs");
    String::from_utf8_lossy(&output.stdout).trim().parse().expect("a duration")
}

#[laravel::test(app = with_ffmpeg)]
async fn stream_a_flac_transcode_and_reuse_it(app: Application) -> laravel::Result<()> {
    if app::helpers::find_ffmpeg_path().is_none() {
        return Ok(());
    }
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { path: FLAC, mime_type: "audio/flac", length: 10.0 }).await?;
    let token = token_manager::create_composite_token(&user).await?.audio_token;

    let response = app.get(format!("/play/{}?t={token}", song.id)).await;
    response
        .assert_ok()
        .assert_header("content-type", "audio/x-m4a")
        .assert_header("accept-ranges", "bytes");
    let transcode = Transcode::query().first().await?.expect("a transcode");
    assert_eq!(transcode.bit_rate, 128);
    assert_eq!(response.header("content-length"), Some(&*transcode.file_size.unwrap().to_string()));
    assert!(transcode.location.ends_with(".m4a") && transcode.location.contains("/transcodes/128/"));
    assert!((ffmpeg_duration(Path::new(&transcode.location)) - 10.0).abs() < 0.2);

    // A range of the same transcode, without transcoding again.
    app.get(format!("/play/{}?t={token}", song.id))
        .header("range", "bytes=0-1")
        .await
        .assert_status(206)
        .assert_header("content-length", "2");
    let again = Transcode::query().get().await?;
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].location, transcode.location);

    // A forced transcode uses the user's quality, as its own row.
    app.get(format!("/play/{}/1?t={token}", song.id)).await.assert_ok();
    let quality = user.decoded_preferences()?.transcode_quality;
    assert!(
        Transcode::query()
            .filter(laravel::db::col("bit_rate").eq(quality))
            .first()
            .await?
            .is_some()
    );
    Ok(())
}

fn without_ffmpeg() -> Application {
    app::testing::configure().with_env("FFMPEG_PATH", "/nonexistent/ffmpeg").create()
}

#[laravel::test(app = without_ffmpeg)]
async fn answer_500_when_ffmpeg_is_missing(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { path: FLAC, mime_type: "audio/flac" }).await?;
    let token = token_manager::create_composite_token(&user).await?.audio_token;

    app.get(format!("/play/{}/1?t={token}", song.id))
        .header("accept", "application/json")
        .await
        .assert_status(500)
        .assert_json_path("message", "ffmpeg not found or not executable.");
    Ok(())
}

/// A transcode row and file Rust made are what PHP's `LocalTranscodingStrategy` serves, without
/// transcoding again (its Transcoder is replaced with one that fails).
#[laravel::test]
async fn php_reuses_a_transcode_rust_made() -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_transcoding") else {
        return Ok(());
    };
    if app::helpers::find_ffmpeg_path().is_none() {
        return Ok(());
    }
    let artifacts = std::env::temp_dir().join(format!("koel-transcoding-{}", Ulid::generate()));
    let rust = shared
        .configure()
        .with_env("ARTIFACTS_PATH", artifacts.to_str().unwrap())
        .create();

    let (song_id, location) = rust
        .scope(async || {
            let song = Song::query().first().await?.expect("a song");
            let mtime = laravel::now().timestamp().as_second() - 60;
            laravel::db::table("songs")
                .filter(laravel::db::col("id").eq(song.id.to_string()))
                .update(laravel::db::values! { path: FLAC, mtime: mtime })
                .await?;
            let song = Song::find(song.id.clone()).await?.expect("the song");
            let location = TranscodingStrategy::Local.get_transcode_location(&song, 128, None).await?;
            laravel::Result::<(String, String)>::Ok((song.id.to_string(), location))
        })
        .await?;

    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/transcoding/legacy.php");
    let php = shared.php(&script, &[&song_id, "128"], "");

    assert_eq!(php.trim(), location);
    Ok(())
}
