//! `GET play/{songId}/{transcode?}/{bitRate?}` and the Streamer: tests/Feature/SongPlayTest.php and
//! the local cases of tests/Integration/Services/Streamer/StreamerTest.php. Requests for adapters
//! Rust doesn't have yet (transcoding, episodes, cloud storage) must reach PHP.

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use app::enums::{Edition, SongStorageType};
use app::models::{Setting, Song, User};
use app::services::license::LicenseStatus;
use app::services::streamer::{Adapter, LosslessFormat, RequestedStreamingConfig, Streamer};
use app::services::token_manager;
use laravel::http::Method;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;

const BLANK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/songs/blank.mp3");
const FLAC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/songs/full-vorbis-comments.flac");

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

/// A user, a song at `path` and the user's audio token.
async fn song_at(path: &str) -> laravel::Result<(User, Song, String)> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { path: path }).await?;
    let token = token_manager::create_composite_token(&user).await?.audio_token;

    Ok((user, song, token))
}

async fn play(app: &Application, song: &Song, token: &str, range: Option<&str>) -> TestResponse {
    let request = app.get(format!("/play/{}?t={token}", song.id));
    match range {
        Some(range) => request.header("range", range).await,
        None => request.await,
    }
}

#[laravel::test]
async fn serve_the_exact_range_asked(app: Application) -> laravel::Result<()> {
    let (_, song, token) = song_at(BLANK).await?;
    let file = std::fs::read(BLANK)?;
    let size = file.len();

    let response = play(&app, &song, &token, Some("bytes=0-99")).await;
    response
        .assert_status(206)
        .assert_header("content-length", "100")
        .assert_header("content-range", &format!("bytes 0-99/{size}"));
    assert_eq!(response.text(), String::from_utf8_lossy(&file[..100]));

    // Safari's probe...
    play(&app, &song, &token, Some("bytes=0-1"))
        .await
        .assert_status(206)
        .assert_header("content-length", "2")
        .assert_header("content-range", &format!("bytes 0-1/{size}"));

    // ...and a seek to the middle.
    let offset = size / 2;
    let response = play(&app, &song, &token, Some(&format!("bytes={offset}-{}", offset + 63))).await;
    response.assert_status(206);
    assert_eq!(response.text(), String::from_utf8_lossy(&file[offset..offset + 64]));
    Ok(())
}

#[laravel::test]
async fn serve_the_whole_file_with_binary_file_response_headers(app: Application) -> laravel::Result<()> {
    let (_, song, token) = song_at(BLANK).await?;
    let size = std::fs::metadata(BLANK)?.len().to_string();

    let response = play(&app, &song, &token, None).await;
    response
        .assert_ok()
        .assert_header("content-length", &size)
        .assert_header("accept-ranges", "bytes")
        .assert_header("content-type", "audio/mpeg")
        .assert_header("content-disposition", "inline; filename=blank.mp3")
        .assert_header("cache-control", "public");
    assert_eq!(response.text(), String::from_utf8_lossy(&std::fs::read(BLANK)?));

    // A range only Symfony's single `bytes=` form names is ignored: the whole file, not a 416.
    for range in ["bytes=99999999-", "bytes=5-2", "bytes=0-1,5-6", "items=0-1"] {
        play(&app, &song, &token, Some(range))
            .await
            .assert_ok()
            .assert_header("content-length", &size)
            .assert_header_missing("content-range");
    }

    // HEAD: the headers without the body, and a range doesn't apply.
    let head = app
        .request(Method::HEAD, format!("/play/{}?t={token}", song.id))
        .header("range", "bytes=0-1")
        .await;
    head.assert_ok().assert_header("content-length", &size);
    assert_eq!(head.text(), "");
    Ok(())
}

#[laravel::test]
async fn refuse_a_range_that_starts_past_the_end(app: Application) -> laravel::Result<()> {
    let (_, song, token) = song_at(BLANK).await?;
    let size = std::fs::metadata(BLANK)?.len();

    let response = play(&app, &song, &token, Some(&format!("bytes={}-{}", size + 1, size + 64))).await;
    response
        .assert_status(416)
        .assert_header("content-range", &format!("bytes */{size}"))
        .assert_header("content-length", "0");
    assert_eq!(response.text(), "");
    Ok(())
}

#[laravel::test]
async fn honor_a_range_only_while_if_range_names_the_files_date(app: Application) -> laravel::Result<()> {
    let (_, song, token) = song_at(BLANK).await?;
    let last_modified = play(&app, &song, &token, None)
        .await
        .header("last-modified")
        .expect("Last-Modified")
        .to_owned();

    let ranged = |if_range: String| {
        app.get(format!("/play/{}?t={token}", song.id))
            .header("range", "bytes=0-1")
            .header("if-range", if_range)
    };
    ranged(last_modified).await.assert_status(206);
    ranged("Thu, 01 Jan 1970 00:00:00 GMT".into()).await.assert_ok();
    Ok(())
}

#[laravel::test]
async fn type_the_file_by_its_content_not_its_name(app: Application) -> laravel::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("Sigur Rós.mp3");
    std::fs::copy(FLAC, &path)?;
    let (_, song, token) = song_at(path.to_str().unwrap()).await?;
    let mut song = song;
    // A client that plays FLAC gets it as it is, whatever the name says.
    laravel::model::update!(song { mime_type: "audio/flac" }).await?;

    app.get(format!("/play/{}?t={token}&lossless[]=flac", song.id))
        .await
        .assert_ok()
        .assert_header("content-type", "audio/flac")
        .assert_header(
            "content-disposition",
            "inline; filename=\"Sigur R_s.mp3\"; filename*=utf-8''Sigur%20R%C3%B3s.mp3",
        );
    Ok(())
}

#[laravel::test]
async fn answer_a_missing_file_with_a_404(app: Application) -> laravel::Result<()> {
    let (_, song, token) = song_at("/nonexistent/song.mp3").await?;

    let page = play(&app, &song, &token, None).await;
    page.assert_not_found();
    assert!(page.text().contains("<title>Not Found</title>"), "koel's 404 page");

    app.get(format!("/play/{}?t={token}", song.id))
        .header("accept", "application/json")
        .await
        .assert_not_found()
        .assert_exact_json(json!({ "message": "" }));
    app.get(format!("/play/not-a-song?t={token}"))
        .header("accept", "application/json")
        .await
        .assert_not_found()
        .assert_exact_json(json!({ "message": "No query results for model [App\\Models\\Song] not-a-song" }));
    Ok(())
}

#[laravel::test]
async fn validate_the_lossless_formats(app: Application) -> laravel::Result<()> {
    let (_, song, token) = song_at(BLANK).await?;
    let json = |query: &str| {
        app.get(format!("/play/{}?t={token}&{query}", song.id))
            .header("accept", "application/json")
    };

    json("lossless[]=FLAC&lossless[]=wav")
        .await
        .assert_unprocessable()
        .assert_json_path("errors", json!({ "lossless.0": ["The selected lossless.0 is invalid."] }));
    json("lossless=flac")
        .await
        .assert_unprocessable()
        .assert_json_path("errors", json!({ "lossless": ["The lossless must be an array."] }));
    json("lossless[]=alac&lossless[]=aiff").await.assert_ok();

    // A browser goes back.
    app.get(format!("/play/{}?t={token}&lossless[]=mp3", song.id))
        .header("referer", "http://localhost/#/queue")
        .await
        .assert_redirect_to("http://localhost/#/queue");
    Ok(())
}

fn with_x_sendfile() -> Application {
    app::testing::configure().with_env("STREAMING_METHOD", "x-sendfile").create()
}

fn with_x_accel_redirect() -> Application {
    app::testing::configure().with_env("STREAMING_METHOD", "x-accel-redirect").create()
}

#[laravel::test(app = with_x_sendfile)]
async fn send_only_the_x_sendfile_headers(app: Application) -> laravel::Result<()> {
    let (_, song, token) = song_at("/var/media/Rock/Song.MP3").await?;

    let response = play(&app, &song, &token, Some("bytes=0-1")).await;
    response
        .assert_ok()
        .assert_header("x-sendfile", "/var/media/Rock/Song.MP3")
        .assert_header("content-type", "audio/MP3")
        .assert_header("content-disposition", "inline; filename=\"Song.MP3\"")
        .assert_header_missing("cache-control")
        .assert_header_missing("content-range");
    assert_eq!(response.text(), "");
    Ok(())
}

#[laravel::test(app = with_x_accel_redirect)]
async fn send_only_the_x_accel_redirect_headers(app: Application) -> laravel::Result<()> {
    Setting::set("media_path", "/var/media", None).await?;
    let (_, song, token) = song_at("/var/media/Rock/song.flac").await?;
    let mut song = song;
    laravel::model::update!(song { mime_type: "audio/flac" }).await?;

    let response = app.get(format!("/play/{}?t={token}&lossless[]=flac", song.id)).await;
    response
        .assert_ok()
        .assert_header("x-media-root", "/var/media")
        .assert_header("x-accel-redirect", "/media//Rock/song.flac")
        .assert_header("content-type", "audio/flac")
        .assert_header("content-disposition", "inline; filename=\"song.flac\"")
        .assert_header_missing("cache-control");
    assert_eq!(response.text(), "");
    Ok(())
}

/// The request lines the PHP stand-in got.
static PHP_REQUESTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// An app whose PHP is a stand-in that answers every request with `x-served-by: php` and records
/// its request line in [`PHP_REQUESTS`], with an "ffmpeg" (any executable).
fn with_legacy_stand_in() -> Application {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            let mut request = Vec::new();
            let mut buffer = [0; 4096];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                match socket.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => request.extend_from_slice(&buffer[..read]),
                }
            }
            let line = String::from_utf8_lossy(&request).lines().next().unwrap_or_default().to_owned();
            PHP_REQUESTS.lock().unwrap().push(line);
            let _ = socket.write_all(
                b"HTTP/1.1 200 OK\r\nX-Served-By: php\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });

    app::testing::configure()
        .with_env("KOEL_LEGACY_URL", &url)
        .with_env("FFMPEG_PATH", std::env::current_exe().unwrap().to_str().unwrap())
        .create()
}

#[laravel::test(app = with_legacy_stand_in)]
async fn send_the_adapters_rust_lacks_to_php(app: Application) -> laravel::Result<()> {
    let (_, mp3, token) = song_at(BLANK).await?;
    let flac = create!(Song::factory() { path: FLAC, mime_type: "audio/flac" }).await?;
    let episode = Song::factory().as_episode().create().await?;
    let on_s3 = create!(Song::factory() { storage: SongStorageType::S3, path: "s3://koel/song.mp3" }).await?;

    let reaches_php = async |path: String| {
        app.get(format!("{path}?t={token}"))
            .await
            .assert_ok()
            .assert_header("x-served-by", "php");
        let last = PHP_REQUESTS.lock().unwrap().last().cloned();
        assert_eq!(last, Some(format!("GET {path}?t={token} HTTP/1.1")));
    };
    // FLAC transcodes (TRANSCODE_FLAC is on by default)...
    reaches_php(format!("/play/{}", flac.id)).await;
    // ...and so does anything with `/1` (the bit rate in the path is ignored)...
    reaches_php(format!("/play/{}/1", mp3.id)).await;
    reaches_php(format!("/play/{}/1/320", mp3.id)).await;
    // ...episodes stream through the podcast adapter...
    reaches_php(format!("/play/{}", episode.id)).await;

    // ...and S3 redirects, with Plus. Community refuses the storage itself.
    let requests = PHP_REQUESTS.lock().unwrap().len();
    app.get(format!("/play/{}?t={token}", on_s3.id)).await.assert_server_error();
    plus(&app);
    reaches_php(format!("/play/{}", on_s3.id)).await;

    // `/0` doesn't force a transcode, and an MP3 streams here.
    app.get(format!("/play/{}/0?t={token}", mp3.id))
        .await
        .assert_ok()
        .assert_header_missing("x-served-by");
    assert_eq!(PHP_REQUESTS.lock().unwrap().len(), requests + 1);
    Ok(())
}

fn config(transcode: bool, lossless: &[LosslessFormat]) -> Option<RequestedStreamingConfig> {
    Some(RequestedStreamingConfig {
        transcode,
        client_lossless_formats: lossless.to_vec(),
        ..RequestedStreamingConfig::default()
    })
}

async fn adapter(song: Song, config: Option<RequestedStreamingConfig>) -> laravel::Result<Adapter> {
    Ok(Streamer::new(song, config).await?.adapter())
}

fn with_ffmpeg() -> Application {
    app::testing::configure()
        .with_env("FFMPEG_PATH", std::env::current_exe().unwrap().to_str().unwrap())
        .create()
}

#[laravel::test(app = with_ffmpeg)]
async fn resolve_adapters(app: Application) -> laravel::Result<()> {
    let song = |storage: SongStorageType| create!(Song::factory() { storage: storage });

    for storage in [SongStorageType::S3, SongStorageType::Dropbox, SongStorageType::Sftp, SongStorageType::WebDav] {
        let error = Streamer::new(song(storage).await?, None).await.err().expect("Plus only");
        assert_eq!(error.to_string(), "This feature is only available in Koel Plus.");
    }
    assert_eq!(adapter(song(SongStorageType::S3Lambda).await?, None).await?, Adapter::S3Compatible);
    assert_eq!(adapter(song(SongStorageType::Local).await?, None).await?, Adapter::Php);

    plus(&app);
    assert_eq!(adapter(song(SongStorageType::S3).await?, None).await?, Adapter::S3Compatible);
    assert_eq!(adapter(song(SongStorageType::Dropbox).await?, None).await?, Adapter::Dropbox);
    assert_eq!(adapter(song(SongStorageType::Sftp).await?, None).await?, Adapter::Sftp);
    assert_eq!(adapter(song(SongStorageType::WebDav).await?, None).await?, Adapter::WebDav);

    assert_eq!(adapter(Song::factory().as_episode().create().await?, None).await?, Adapter::Podcast);
    Ok(())
}

#[laravel::test(app = with_ffmpeg)]
async fn transcode_by_format_and_request(_app: Application) -> laravel::Result<()> {
    let flac = create!(Song::factory() { mime_type: "audio/flac" }).await?;
    let aiff = create!(Song::factory() { mime_type: "audio/aiff" }).await?;
    let mp3 = Song::factory().create().await?;

    assert_eq!(adapter(flac.clone(), None).await?, Adapter::Transcoding);
    assert_eq!(adapter(aiff.clone(), None).await?, Adapter::Transcoding);
    assert_eq!(adapter(mp3.clone(), config(true, &[])).await?, Adapter::Transcoding);
    assert_eq!(adapter(mp3, config(false, &[])).await?, Adapter::Php);
    // A client that plays the lossless format natively gets the original...
    assert_eq!(adapter(flac.clone(), config(false, &[LosslessFormat::Flac])).await?, Adapter::Php);
    assert_eq!(adapter(aiff.clone(), config(false, &[LosslessFormat::Aiff])).await?, Adapter::Php);
    assert_eq!(adapter(aiff.clone(), config(false, &[LosslessFormat::Flac])).await?, Adapter::Transcoding);
    // ...as does Subsonic's `format=raw`.
    let raw = Some(RequestedStreamingConfig {
        stream_original: true,
        ..RequestedStreamingConfig::default()
    });
    assert_eq!(adapter(flac, raw).await?, Adapter::Php);
    Ok(())
}

fn without_flac_transcoding() -> Application {
    app::testing::configure()
        .with_env("FFMPEG_PATH", std::env::current_exe().unwrap().to_str().unwrap())
        .with_env("TRANSCODE_FLAC", "false")
        .create()
}

#[laravel::test(app = without_flac_transcoding)]
async fn stream_flac_as_it_is_when_configured_so(_app: Application) -> laravel::Result<()> {
    let flac = create!(Song::factory() { mime_type: "audio/flac" }).await?;
    assert_eq!(adapter(flac, None).await?, Adapter::Php);
    // `audio/x-flac` is on the always-transcode list.
    let x_flac = create!(Song::factory() { mime_type: "audio/x-flac" }).await?;
    assert_eq!(adapter(x_flac, None).await?, Adapter::Transcoding);
    Ok(())
}

fn without_ffmpeg() -> Application {
    app::testing::configure().with_env("FFMPEG_PATH", "/nonexistent/ffmpeg").create()
}

#[laravel::test(app = without_ffmpeg)]
async fn never_transcode_by_format_without_ffmpeg(_app: Application) -> laravel::Result<()> {
    let flac = create!(Song::factory() { mime_type: "audio/flac" }).await?;
    assert_eq!(adapter(flac.clone(), None).await?, Adapter::Php);
    // A forced transcode still goes to the transcoding adapter, which answers that ffmpeg is missing.
    assert_eq!(adapter(flac, config(true, &[])).await?, Adapter::Transcoding);
    Ok(())
}

#[laravel::test(app = with_x_accel_redirect)]
async fn resolve_the_local_adapter_from_the_streaming_method(_app: Application) -> laravel::Result<()> {
    assert_eq!(adapter(Song::factory().create().await?, None).await?, Adapter::XAccelRedirect);
    Ok(())
}
