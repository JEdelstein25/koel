//! Audio analysis. Ports tests/Unit/Services/AudioAnalysis/AudioAnalyzerTest.php,
//! AnalyzeAudioOnScanTest.php, tests/Unit/KoelPlus/Services/AudioAnalysis/AnalyzeAudioOnScanTest.php
//! and tests/Unit/Jobs/AnalyzeSongAudioJobTest.php. Where PHP is present, PHP's and Rust's
//! analyses of tests/songs/full.mp3 are compared.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use app::enums::{Edition, SongStorageType};
use app::jobs::AnalyzeSongAudio;
use app::media::analysis::{AnalyzeAudioOnScan, AudioAnalysisFailed, AudioAnalyzer, TIMEOUT_SECONDS};
use app::media::scanning::tags::FileScanner;
use app::media::scanning::{IndividualFileHandler, ScanConfiguration};
use app::models::{Setting, Song, SongAnalysis, User};
use app::services::license::LicenseStatus;
use app::testing::SharedDatabase;
use laravel::model::create;
use laravel::process;
use laravel::queue::{self, Job as _};
use laravel::storage as disks;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const LOUDNESS_SUMMARY: &str = "[Parsed_ebur128_1 @ 0x600] Summary:

  Integrated loudness:
    I:         -10.2 LUFS
    Threshold: -20.4 LUFS

  True peak:
    Peak:        1.5 dBFS
";

fn squared_samples(count: usize, sample: f32) -> Vec<u8> {
    std::iter::repeat_n(sample.to_le_bytes(), count).flatten().collect()
}

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

/// An executable that exists, as PHP's tests use `PHP_BINARY`.
fn an_executable() -> Option<PathBuf> {
    Some("/bin/sh".into())
}

fn on() -> AnalyzeAudioOnScan {
    AnalyzeAudioOnScan {
        enabled: true,
        ffmpeg_path: an_executable(),
        queue: None,
    }
}

async fn analysis_of(song: &Song) -> laravel::Result<SongAnalysis> {
    Ok(SongAnalysis::find(song.id.clone()).await?.expect("the song has an analysis"))
}

/// The `waveform` column's text as stored.
async fn stored_waveform(song: &Song) -> laravel::Result<String> {
    let id = song.id.to_string();
    let stored = if laravel::config().database.default == "pgsql" {
        laravel::db::query!("SELECT waveform::text FROM song_analyses WHERE song_id = {id}")
            .scalar::<String>()
            .await?
    } else {
        laravel::db::query!("SELECT waveform FROM song_analyses WHERE song_id = {id}")
            .scalar::<String>()
            .await?
    };

    Ok(stored.expect("a row"))
}

// AudioAnalyzerTest

#[laravel::test]
async fn store_loudness_true_peak_and_waveform(_app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    let mut output = squared_samples(800, 0.0625);
    output.extend(squared_samples(800, 0.5625));
    let processes = process::fake().with(
        "*",
        process::result().output(output).error_output(LOUDNESS_SUMMARY),
    );

    AudioAnalyzer::new("/usr/bin/ffmpeg")
        .analyze_song(&song, Path::new("/music/song.mp3"))
        .await?;

    let analysis = analysis_of(&song).await?;
    assert_eq!(analysis.loudness, -10.2);
    assert_eq!(analysis.true_peak, 1.5);
    let expected: Vec<f64> = [vec![0.25; 400], vec![0.75; 400]].concat();
    assert_eq!(analysis.waveform, json!(expected));

    // PHP's command line, argument for argument.
    processes.assert_ran_where(|process| {
        process.program() == "/usr/bin/ffmpeg"
            && process.arguments()
                == [
                    "-hide_banner",
                    "-nostdin",
                    "-i",
                    "/music/song.mp3",
                    "-filter_complex",
                    "[0:a]asplit=2[loudness][waveform];\
                     [loudness]ebur128=peak=true:framelog=quiet[loudness_out];\
                     [waveform]aformat=sample_fmts=flt:channel_layouts=mono,aeval=val(0)*val(0),aresample=100[waveform_out]",
                    "-map",
                    "[loudness_out]",
                    "-f",
                    "null",
                    "-",
                    "-map",
                    "[waveform_out]",
                    "-f",
                    "f32le",
                    "-",
                ]
            && process.timeout() == Some(std::time::Duration::from_secs(300).into())
    });

    Ok(())
}

#[laravel::test]
async fn replace_an_existing_waveform(_app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    SongAnalysis::factory().for_(SongAnalysis::song, &song).create().await?;
    let _processes = process::fake().with(
        "*",
        process::result()
            .output(squared_samples(8, 0.25))
            .error_output(LOUDNESS_SUMMARY),
    );

    AudioAnalyzer::new("/usr/bin/ffmpeg")
        .analyze_song(&song, Path::new("/music/song.mp3"))
        .await?;

    assert_eq!(analysis_of(&song).await?.waveform, json!(vec![0.5; 8]));
    assert_eq!(SongAnalysis::query().count().await?, 1);

    Ok(())
}

#[laravel::test]
async fn store_whole_waveform_points_as_php_s_json_encode_writes_them(_app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    // Ten samples make 10 points: silence and full scale, plus one partial point.
    let mut output = squared_samples(4, 0.0);
    output.extend(squared_samples(4, 1.0));
    output.extend(squared_samples(2, 0.0004));
    let _processes = process::fake().with("*", process::result().output(output).error_output(LOUDNESS_SUMMARY));

    AudioAnalyzer::new("/usr/bin/ffmpeg")
        .analyze_song(&song, Path::new("/music/song.mp3"))
        .await?;

    // Compared as JSON, where `0` and `0.0` differ: PostgreSQL's `json` keeps the spacing of the
    // writer.
    let stored: Value = serde_json::from_str(&stored_waveform(&song).await?)?;
    assert_eq!(stored, serde_json::from_str::<Value>("[0,0,0,0,1,1,1,1,0.02,0.02]")?);

    Ok(())
}

#[laravel::test]
async fn throw_when_ffmpeg_fails(_app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    let _processes = process::fake().with("*", process::result().error_output("Invalid data").exit_code(1));

    let error = AudioAnalyzer::new("/usr/bin/ffmpeg")
        .analyze_song(&song, Path::new("/music/song.mp3"))
        .await
        .unwrap_err();

    assert!(error.is::<AudioAnalysisFailed>());
    assert_eq!(error.to_string(), "Audio analysis failed: Invalid data");
    assert!(SongAnalysis::find(song.id.clone()).await?.is_none());

    Ok(())
}

#[laravel::test]
async fn throw_when_the_loudness_is_unmeasurable(_app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    let _processes = process::fake().with(
        "*",
        process::result().output(squared_samples(8, 0.0)).error_output(
            "  Integrated loudness:
    I:         -70.0 LUFS
  True peak:
    Peak:       -inf dBFS
",
        ),
    );

    let error = AudioAnalyzer::new("/usr/bin/ffmpeg")
        .analyze_song(&song, Path::new("/music/song.mp3"))
        .await
        .unwrap_err();

    assert!(error.is::<AudioAnalysisFailed>());
    assert!(SongAnalysis::find(song.id.clone()).await?.is_none());

    Ok(())
}

// AnalyzeAudioOnScanTest (Community)

#[laravel::test]
async fn do_nothing_without_koel_plus(_app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    let queue = queue::fake();

    on().analyze_song_if_enabled(&song).await;

    queue.assert_nothing_pushed();
    Ok(())
}

// KoelPlus/AnalyzeAudioOnScanTest

#[laravel::test]
async fn queue_the_analysis(app: Application) -> laravel::Result<()> {
    plus(&app);
    let song = Song::factory().create().await?;
    let queue = queue::fake();

    on().analyze_song_if_enabled(&song).await;

    queue.assert_pushed_times::<AnalyzeSongAudio>(1);
    queue.assert_pushed_where::<AnalyzeSongAudio>(|job| job.song.id == song.id);
    Ok(())
}

fn queueing() -> Application {
    app::testing::configure()
        .with_envs([
            ("QUEUE_CONNECTION", "database"),
            ("BROADCAST_CONNECTION", "reverb"),
            ("REVERB_APP_ID", "koel"),
            ("REVERB_APP_KEY", "koel-reverb-key"),
            ("REVERB_APP_SECRET", "koel-reverb-secret"),
        ])
        .create()
}

#[laravel::test(app = queueing)]
async fn queue_the_analysis_on_the_configured_queue(app: Application) -> laravel::Result<()> {
    plus(&app);
    assert!(app::jobs::should_queue());
    let song = Song::factory().create().await?;
    let queue = queue::fake();

    AnalyzeAudioOnScan {
        queue: Some("analysis".into()),
        ..on()
    }
    .analyze_song_if_enabled(&song)
    .await;
    on().analyze_song_if_enabled(&song).await;

    // Rust's own queue, so PHP's worker on `analysis` never takes the job.
    queue.assert_pushed_where::<AnalyzeSongAudio>(|job| job.queue() == "koel-rust-analysis");
    queue.assert_pushed_where::<AnalyzeSongAudio>(|job| job.queue() == "koel-rust");
    Ok(())
}

#[laravel::test]
async fn do_nothing_when_turned_off(app: Application) -> laravel::Result<()> {
    plus(&app);
    let song = Song::factory().create().await?;
    let queue = queue::fake();

    AnalyzeAudioOnScan::default().analyze_song_if_enabled(&song).await;

    queue.assert_nothing_pushed();
    Ok(())
}

fn ffmpeg_fails() -> Application {
    app::testing::configure().with_env("FFMPEG_PATH", "/bin/sh").create()
}

#[laravel::test(app = ffmpeg_fails)]
async fn keep_the_scan_going_when_an_inline_job_fails(app: Application) -> laravel::Result<()> {
    plus(&app);
    let song = Song::factory().create().await?;
    let processes = process::fake().with("*", process::result().error_output("ffmpeg failed").exit_code(1));

    on().analyze_song_if_enabled(&song).await;

    // The job ran inline and failed, and the failure stayed inside.
    assert_eq!(processes.ran().len(), 1);
    assert_eq!(processes.ran()[0].program(), "/bin/sh");
    assert!(SongAnalysis::find(song.id.clone()).await?.is_none());
    Ok(())
}

#[laravel::test]
async fn do_nothing_without_ffmpeg(app: Application) -> laravel::Result<()> {
    plus(&app);
    let song = Song::factory().create().await?;
    let queue = queue::fake();

    AnalyzeAudioOnScan {
        ffmpeg_path: Some("/nonexistent/ffmpeg".into()),
        ..on()
    }
    .analyze_song_if_enabled(&song)
    .await;
    // A directory isn't an executable either.
    AnalyzeAudioOnScan {
        ffmpeg_path: Some("/usr/bin".into()),
        ..on()
    }
    .analyze_song_if_enabled(&song)
    .await;

    queue.assert_nothing_pushed();
    Ok(())
}

fn analyzing_on_scan() -> Application {
    app::testing::configure()
        .with_envs([("ANALYZE_AUDIO_ON_SCAN", "true"), ("FFMPEG_PATH", "/bin/sh")])
        .create()
}

/// IndividualFileHandler::handle queues the analysis of the song it wrote.
#[laravel::test(app = analyzing_on_scan)]
async fn scanning_a_file_queues_its_analysis(app: Application) -> laravel::Result<()> {
    plus(&app);
    let queue = queue::fake();
    let _images = disks::fake("images")?;
    let media = tempfile::tempdir()?;
    Setting::set("media_path", media.path().to_string_lossy(), None).await?;
    let owner = User::factory().admin().create().await?;
    let path = full_mp3().to_string_lossy().into_owned();

    let result = IndividualFileHandler::new(FileScanner::default())
        .handle(&path, &ScanConfiguration::new(owner.id))
        .await;
    assert_eq!(result.error, None);

    let song = Song::query().filter(Song::path.eq(path.as_str())).first().await?.expect("scanned");
    queue.assert_pushed_times::<AnalyzeSongAudio>(1);
    queue.assert_pushed_where::<AnalyzeSongAudio>(|job| job.song.id == song.id);
    Ok(())
}

// AnalyzeSongAudioJobTest

#[laravel::test]
async fn analyze_the_song_file(_app: Application) -> laravel::Result<()> {
    let song = create!(Song::factory() { path: "/music/song.mp3".to_owned() }).await?;
    let processes = process::fake().with(
        "*",
        process::result()
            .output(squared_samples(8, 0.25))
            .error_output(LOUDNESS_SUMMARY),
    );

    AnalyzeSongAudio { song: song.clone() }
        .analyze(&AudioAnalyzer::new("/usr/bin/ffmpeg"))
        .await?;

    processes.assert_ran_where(|process| process.arguments()[3] == "/music/song.mp3");
    assert_eq!(analysis_of(&song).await?.loudness, -10.2);
    Ok(())
}

fn on_fake_s3() -> Application {
    let artifacts = tempfile::tempdir().unwrap().keep();
    app::testing::configure()
        .with_env("ARTIFACTS_PATH", artifacts.to_string_lossy())
        .with_envs([
            ("AWS_ACCESS_KEY_ID", "koel"),
            ("AWS_SECRET_ACCESS_KEY", "koel-secret"),
            ("AWS_REGION", "us-east-1"),
            ("AWS_BUCKET", "koel"),
            ("AWS_ENDPOINT", "http://127.0.0.1:9000"),
            ("AWS_USE_PATH_STYLE_ENDPOINT", "true"),
        ])
        .create()
}

#[laravel::test(app = on_fake_s3)]
async fn analyze_a_temporary_copy_of_a_remote_file(_app: Application) -> laravel::Result<()> {
    let disk = disks::fake("s3")?;
    disk.put("song.mp3", "audio").await?;
    let song = create!(Song::factory() {
        path: "s3://koel/song.mp3".to_owned(),
        storage: SongStorageType::S3,
    })
    .await?;
    let processes = process::fake().with(
        "*",
        process::result()
            .output(squared_samples(8, 0.25))
            .error_output(LOUDNESS_SUMMARY),
    );

    AnalyzeSongAudio { song: song.clone() }
        .analyze(&AudioAnalyzer::new("/usr/bin/ffmpeg"))
        .await?;

    let ran = processes.ran();
    let local_copy = PathBuf::from(&ran[0].arguments()[3]);
    assert_ne!(local_copy, Path::new("s3://koel/song.mp3"));
    assert!(!local_copy.exists(), "the temporary copy is deleted");
    assert_eq!(analysis_of(&song).await?.true_peak, 1.5);
    Ok(())
}

#[laravel::test(app = on_fake_s3)]
async fn delete_the_temporary_copy_when_the_analysis_fails(_app: Application) -> laravel::Result<()> {
    let disk = disks::fake("s3")?;
    disk.put("song.mp3", "audio").await?;
    let song = create!(Song::factory() {
        path: "s3://koel/song.mp3".to_owned(),
        storage: SongStorageType::S3,
    })
    .await?;
    let processes = process::fake().with("*", process::result().exit_code(1));

    let result = AnalyzeSongAudio { song }
        .analyze(&AudioAnalyzer::new("/usr/bin/ffmpeg"))
        .await;

    assert!(result.is_err());
    assert!(!PathBuf::from(&processes.ran()[0].arguments()[3]).exists());
    Ok(())
}

#[test]
fn outlast_the_longest_allowed_analysis() {
    let timeout = AnalyzeSongAudio::options().timeout.expect("a timeout");

    assert!(*timeout > std::time::Duration::from_secs(TIMEOUT_SECONDS as u64));
}

// PHP and Rust on the same file

fn full_mp3() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tests/songs/full.mp3")
        .canonicalize()
        .unwrap()
}

#[laravel::test]
async fn php_and_rust_store_the_same_analysis_of_a_real_file() -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_audio_analysis") else {
        return Ok(());
    };
    let Some(ffmpeg) = app::helpers::find_ffmpeg_path() else {
        return Ok(());
    };
    let file = full_mp3();
    let rust = shared.app();

    let (php_song, rust_song) = rust
        .scope(async || {
            let songs: Vec<Song> = Song::query().limit(2).get().await?;
            let mut songs = songs.into_iter();
            laravel::Result::<(Song, Song)>::Ok((songs.next().expect("a song"), songs.next().expect("a second song")))
        })
        .await?;

    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio_analysis/legacy.php");
    let php: Value = serde_json::from_str(&shared.php(&script, &[&php_song.id.to_string(), &file.to_string_lossy()], ""))?;

    let stored = rust
        .scope(async || {
            AudioAnalyzer::new(&ffmpeg).analyze_song(&rust_song, &file).await?;
            let analysis = SongAnalysis::find(rust_song.id.clone()).await?.expect("stored");
            let raw = stored_waveform(&rust_song).await?;
            laravel::Result::<(f64, f64, String)>::Ok((analysis.loudness, analysis.true_peak, raw))
        })
        .await?;
    let (loudness, true_peak, raw) = stored;

    assert_eq!(loudness, php["loudness"].as_f64().unwrap());
    assert_eq!(true_peak, php["true_peak"].as_f64().unwrap());

    let php_points: Vec<f64> = serde_json::from_str(php["waveform"].as_str().unwrap())?;
    let rust_points: Vec<f64> = serde_json::from_str(&raw)?;
    assert_eq!(rust_points.len(), php_points.len());
    // About 10 s at 100 Hz: two samples per point.
    assert!(rust_points.len() > 500);
    for (index, (rust, php)) in rust_points.iter().zip(&php_points).enumerate() {
        assert!((rust - php).abs() <= 0.001 + 1e-9, "point {index}: Rust {rust}, PHP {php}");
    }
    // The same JSON, integers where PHP wrote integers.
    assert_eq!(
        serde_json::from_str::<Value>(&raw)?,
        serde_json::from_str::<Value>(php["waveform"].as_str().unwrap())?
    );

    Ok(())
}
