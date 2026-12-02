//! Signed audio and embed URLs (`app::services::streamer::audio_url_signer`) against Laravel PHP.
//!
//! tests/fixtures/signed_urls/php-urls.json holds URLs the legacy app signed at a fixed time
//! (recorded by tests/fixtures/signed_urls/legacy.php): Rust must sign the same inputs to the same
//! bytes and accept PHP's URLs. Where PHP and the legacy checkout exist, PHP also checks what Rust
//! signed, changed and expired. The rest ports the signing cases of
//! tests/Feature/SignedAudioUrlTest.php; the cases that need the routes come with them.

use app::models::*;
use app::services::streamer::audio_url_signer::{self, UrlSigner};
use axum::body::Body;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("../fixtures/signed_urls/php-urls.json")).expect("the fixture is JSON")
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_else(|| panic!("{value} is a string"))
}

/// The keys `lossless[]=..` gives a fixture's formats.
const KEYS: [&str; 4] = ["0", "1", "2", "3"];

fn strings(value: &Value) -> Vec<&str> {
    value.as_array().expect("a list").iter().map(text).collect()
}

/// An application signing with the fixture's keys and URL, with this CDN.
fn fixture_app(fixture: &Value, cdn: Option<&str>) -> (tempfile::TempDir, Application) {
    let base = tempfile::tempdir().unwrap();
    let mut env = vec![
        ("APP_URL".to_owned(), text(&fixture["app_url"]).to_owned()),
        ("APP_KEY".to_owned(), text(&fixture["key"]).to_owned()),
        ("APP_PREVIOUS_KEYS".to_owned(), text(&fixture["old_key"]).to_owned()),
    ];
    env.extend(cdn.map(|cdn| ("CDN_URL".to_owned(), cdn.to_owned())));
    let application = app::configure().for_testing(base.path()).with_envs(env).create();

    (base, application)
}

/// What Rust signs for a fixture case's input, with the signer of its key.
fn sign(case: &Value, signer: &UrlSigner, now: i64) -> String {
    let input = &case["input"];
    let name = text(&case["name"]);
    let user = input["user"].as_str();

    match name.split('/').next().unwrap() {
        "song.play" => signer.song_play_url(
            text(&input["song"]),
            input["length"].as_f64().unwrap(),
            user,
            input["transcode"].as_bool().unwrap(),
            &strings(&input["lossless"])
                .into_iter()
                .enumerate()
                .map(|(key, format)| (KEYS[key], format))
                .collect::<Vec<_>>(),
            now,
        ),
        "radio.stream" => signer.radio_stream_url(text(&input["station"]), user, now),
        "songs.download" => signer.song_download_url(text(&input["song"]), user, now),
        "embeds.stream" => signer.embed_stream_url(
            text(&input["embed"]),
            text(&input["song"]),
            text(&input["options"]),
            now,
        ),
        other => panic!("no signer for {other}"),
    }
}

fn absolute(case: &Value) -> bool {
    text(&case["name"]).starts_with("embeds.stream")
}

fn expires(url: &str) -> i64 {
    let (_, rest) = url.split_once("expires=").expect("an expiry");
    rest.split('&').next().unwrap().parse().unwrap()
}

/// The URL with its song (or station, or embed song) ID swapped for another.
fn tampered(case: &Value, url: &str) -> String {
    let input = &case["input"];
    let id = input["song"].as_str().or(input["station"].as_str()).unwrap();
    // The start of the ID that no encoding changes...
    let plain = id.find(|c: char| !c.is_ascii_alphanumeric() && c != '-').map_or(id, |end| &id[..end]);
    let swapped = url.replacen(plain, &"0".repeat(plain.len()), 1);

    assert_ne!(swapped, url, "{url} holds {plain}");
    swapped
}

#[laravel::test]
async fn rust_signs_what_php_signs_and_accepts_its_urls(_app: Application) {
    let fixture = fixture();
    let now = fixture["now"].as_i64().unwrap();
    let mut failures = Vec::new();

    for case in fixture["cases"].as_array().unwrap() {
        let name = text(&case["name"]);
        let php = text(&case["url"]);
        let (_base, application) = fixture_app(&fixture, case["input"]["cdn"].as_str());

        application
            .scope(async || {
                let signer = UrlSigner::current();
                let signing = if name.ends_with("previous key") {
                    UrlSigner::new(vec![text(&fixture["old_key"]).to_owned()], text(&fixture["app_url"]))
                } else {
                    signer.clone()
                };

                let rust = sign(case, &signing, now);
                if rust != php {
                    failures.push(format!("{name}: PHP signs\n  {php}\nbut Rust\n  {rust}"));
                }

                let ignore: &[&str] = if absolute(case) { &[] } else { &["time"] };
                let check = |url: &str, at: i64| signer.check_url(url, absolute(case), ignore, at);
                let deadline = expires(php);
                for (what, url, at, valid) in [
                    ("PHP's URL", php.to_owned(), now, true),
                    ("PHP's URL at its expiry", php.to_owned(), deadline, true),
                    ("PHP's URL a second later", php.to_owned(), deadline + 1, false),
                    ("PHP's URL with another ID", tampered(case, php), now, false),
                    ("PHP's URL with a planted signature", php.replace("signature=", "signature=0"), now, false),
                ] {
                    if check(&url, at) != valid {
                        failures.push(format!("{name}: {what} should be {}: {url}", if valid { "valid" } else { "invalid" }));
                    }
                }
                // audio.auth ignores the `time` the player adds; the signed middleware doesn't...
                let timed = format!("{php}&time=1234");
                if check(&timed, now) == absolute(case) {
                    failures.push(format!("{name}: `time` is ignored only on relative URLs: {timed}"));
                }
            })
            .await;
    }

    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[laravel::test]
async fn php_accepts_what_rust_signs(_app: Application) {
    let Some(legacy) = app::testing::legacy_php() else {
        return;
    };
    let fixture = fixture();
    let now = fixture["now"].as_i64().unwrap();
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/signed_urls/legacy.php");

    // (URL, absolute, valid at `now`, valid a second after its expiry)...
    let mut urls = Vec::new();
    for case in fixture["cases"].as_array().unwrap() {
        let (_base, application) = fixture_app(&fixture, case["input"]["cdn"].as_str());
        let url = application.scope(async || sign(case, &UrlSigner::current(), now)).await;
        let relative = !absolute(case);

        urls.push((url.clone(), !relative, true));
        urls.push((tampered(case, &url), !relative, false));
        urls.push((format!("{url}&time=1234"), !relative, relative));
    }

    let verify = |at: i64| -> Vec<bool> {
        let input = json!({
            "now": at,
            "key": fixture["key"],
            "previous_keys": [fixture["old_key"]],
            "urls": urls.iter().map(|(url, absolute, _)| json!({"url": url, "absolute": absolute})).collect::<Vec<_>>(),
        });
        let output = std::process::Command::new("php")
            .arg(&script)
            .arg(&legacy)
            .arg("verify")
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write as _;
                child.stdin.take().unwrap().write_all(input.to_string().as_bytes())?;
                child.wait_with_output()
            })
            .expect("php runs");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));

        serde_json::from_slice(&output.stdout).expect("PHP prints its verdicts")
    };

    let at_now = verify(now);
    let much_later = verify(now + 10 * 24 * 60 * 60);
    let mut failures = Vec::new();
    for (index, (url, _, valid)) in urls.iter().enumerate() {
        if at_now[index] != *valid {
            failures.push(format!("PHP finds {url} {} now", if at_now[index] { "valid" } else { "invalid" }));
        }
        if much_later[index] {
            failures.push(format!("PHP finds {url} valid after it expired"));
        }
    }

    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A request for `url`, as a client sends it.
fn request(url: &str) -> laravel::http::Request {
    laravel::http::Request::from_http(axum::http::Request::builder().uri(url).body(Body::empty()).unwrap())
}

/// The URL with another scheme and host.
fn with_origin(url: &str, origin: &str) -> String {
    let path = url.splitn(4, '/').nth(3).expect("a path");
    format!("{origin}/{path}")
}

#[laravel::test]
async fn requests_with_signed_urls_pass_the_route_checks(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { length: 245.3 }).await?;
    let play = audio_url_signer::sign_song_play_url(&song, &user, false, &[("0", "flac")]);

    assert!(audio_url_signer::has_valid_relative_signature_while_ignoring(&request(&play), &["time"]));
    assert!(audio_url_signer::has_valid_relative_signature_while_ignoring(
        &request(&format!("{play}&time=99")),
        &["time"]
    ));
    assert!(!audio_url_signer::has_valid_relative_signature_while_ignoring(
        &request(&format!("{play}&time=99")),
        &[]
    ));
    // Relative: another host doesn't matter...
    let elsewhere = with_origin(&play, "https://cdn.example.com");
    assert_ne!(elsewhere, play);
    assert!(audio_url_signer::has_valid_relative_signature_while_ignoring(&request(&elsewhere), &["time"]));

    let embed = Embed::factory().embedding(&song).create().await?;
    let stream = audio_url_signer::embed_stream_signer(embed.id.as_str(), "eyJ0aGVtZSI6ImRhcmsifQ==")(&song);
    assert!(audio_url_signer::has_valid_signature(&request(&stream)));
    assert!(audio_url_signer::has_valid_signature(&request(&stream.replacen("localhost", "LOCALHOST", 1))));
    // Absolute: another host does...
    assert!(!audio_url_signer::has_valid_signature(&request(
        &with_origin(&stream, "http://evil.example.com")
    )));
    assert!(!audio_url_signer::has_valid_signature(&request(&format!("{stream}&time=1"))));

    Ok(())
}

// tests/Feature/SignedAudioUrlTest.php...

fn valid_now(url: &str) -> bool {
    let now = laravel::now().timestamp().as_second();
    UrlSigner::current().check_url(url, false, &["time"], now)
}

#[laravel::test]
async fn play_with_signed_url(_app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    let url = audio_url_signer::sign_song_play_url(&song, &User::factory().create().await?, false, &[]);

    assert!(url.contains(&format!("/play/{}?expires=", song.id)));
    assert!(valid_now(&url));
    Ok(())
}

#[laravel::test]
async fn reject_signed_url_edited_to_another_song(_app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    let other_song = Song::factory().create().await?;
    let url = audio_url_signer::sign_song_play_url(&song, &User::factory().create().await?, false, &[]);

    assert!(!valid_now(&url.replace(song.id.as_str(), other_song.id.as_str())));
    Ok(())
}

#[laravel::test]
async fn keep_signed_url_valid_for_the_whole_song_plus_half_an_hour(app: Application) -> laravel::Result<()> {
    let song = create!(Song::factory() { length: 3600.0 }).await?;
    let url = audio_url_signer::sign_song_play_url(&song, &User::factory().create().await?, false, &[]);

    app.travel(89.minutes());
    assert!(valid_now(&url));
    Ok(())
}

#[laravel::test]
async fn reject_expired_signed_url(app: Application) -> laravel::Result<()> {
    let song = create!(Song::factory() { length: 3600.0 }).await?;
    let url = audio_url_signer::sign_song_play_url(&song, &User::factory().create().await?, false, &[]);

    app.travel(91.minutes());
    assert!(!valid_now(&url));
    Ok(())
}

#[laravel::test]
async fn download_with_signed_url(_app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    let url = audio_url_signer::sign_song_download_url(&song, &User::factory().create().await?);

    assert!(url.contains("download/songs?"));
    assert!(url.contains("signature="));
    assert!(valid_now(&url));
    Ok(())
}

// fetchSongPlayUrl, playLosslessFileAsIsWhenTheClientSupportsItsCodec and fetchSongDownloadUrl
// request the API routes: tests/it/song_urls.rs.

#[laravel::test]
async fn fetch_radio_station_stream_url(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let station = create!(RadioStation::factory() { user: &user }).await?;
    let url = audio_url_signer::sign_radio_stream_url(&station, &user);

    assert!(url.contains(&format!("radio/stream/{}?", station.id)));
    assert!(url.contains("signature="));
    assert!(valid_now(&url));
    Ok(())
}
