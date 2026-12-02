//! The Subsonic protocol core and the static endpoints: ports of tests/Feature/Subsonic/PingTest,
//! GetLicenseTest, GetMusicFoldersTest, GetOpenSubsonicExtensionsTest and GetNowPlayingTest, the
//! API-key storage case of tests/Feature/SubsonicApiKeyTest (its `api/me` cases are in
//! `profile.rs`; listing and regenerating keys belong to the routes that serve them), the Subsonic
//! part of DisableablePodcastsAndRadioTest, tests/Unit/Exceptions/Subsonic/* and
//! SubsonicAwareErrorRendererTest. Where PHP is present, PHP's `SubsonicResponse` and Rust's
//! serializer render the same payloads byte for byte.

use app::http::subsonic::{Format, SubsonicError, response, subsonic_error_for};
use app::models::{User, now};
use app::services::subsonic_auth;
use laravel::db;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn api_key(user: &User) -> String {
    user.subsonic_api_key.as_deref().expect("new users get a key").to_owned()
}

/// An attribute of the root element, as SimpleXML reads `$xml['name']`.
fn root_attribute(xml: &str, name: &str) -> Option<String> {
    let root = &xml[xml.find("<subsonic-response")?..];
    let start = root.find(&format!(" {name}=\""))? + name.len() + 3;
    Some(root[start..start + root[start..].find('"')?].to_owned())
}

#[laravel::test]
async fn ping_returns_ok_xml_by_default(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let response = app.get(format!("/rest/ping.view?apiKey={}", api_key(&user))).await;

    response.assert_ok().assert_header("content-type", "application/xml");
    let xml = response.text();
    assert_eq!(root_attribute(&xml, "status").as_deref(), Some("ok"));
    assert_eq!(root_attribute(&xml, "version").as_deref(), Some("1.16.1"));
    assert_eq!(root_attribute(&xml, "type").as_deref(), Some("koel"));
    assert_eq!(root_attribute(&xml, "openSubsonic").as_deref(), Some("true"));
    Ok(())
}

#[laravel::test]
async fn ping_returns_ok_json_when_requested(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.get(format!("/rest/ping.view?apiKey={}&f=json", api_key(&user)))
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.status", "ok")
        .assert_json_path("subsonic-response.version", "1.16.1")
        .assert_json_path("subsonic-response.type", "koel")
        .assert_json_path("subsonic-response.openSubsonic", true);
    Ok(())
}

#[laravel::test]
async fn ping_works_without_view_suffix_and_over_post(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.get(format!("/rest/ping?apiKey={}&f=json", api_key(&user)))
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.status", "ok");

    // A form body is input too...
    app.post("/rest/ping.view?c=client")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(format!("apiKey={}&f=json", api_key(&user)))
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.status", "ok");

    // ...and a key in both is a list, as in PHP's NormalizeSubsonicArrayParams...
    app.post(format!("/rest/ping.view?f=json&apiKey={}", api_key(&user)))
        .header("content-type", "application/x-www-form-urlencoded")
        .body(format!("apiKey={}", api_key(&user)))
        .await
        .assert_json_path("subsonic-response.error.code", 10);
    Ok(())
}

#[laravel::test]
async fn only_the_view_suffix_is_accepted(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.get(format!("/rest/ping.json?apiKey={}&f=json", api_key(&user)))
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.status", "failed")
        .assert_json_path("subsonic-response.error.code", 70);
    Ok(())
}

/// Endpoints koel doesn't have, which real clients call, answer 200 with code 70, credentials or
/// not, and without the build header, as PHP's router turns them away before the route's
/// middleware.
#[laravel::test]
async fn unknown_endpoints_are_code_70(app: Application) -> laravel::Result<()> {
    for path in ["/rest/getTopSongs.view?f=json", "/rest/jukeboxControl?f=json&apiKey=nope"] {
        app.get(path)
            .await
            .assert_ok()
            .assert_header_missing("x-koel-build")
            .assert_json_path("subsonic-response.error.code", 70)
            .assert_json_path("subsonic-response.error.message", "The requested data was not found.");
    }

    let xml = app.get("/rest/tokenInfo.view").await.text();
    assert!(xml.contains("<error code=\"70\" message=\"The requested data was not found.\"/>"), "{xml}");
    Ok(())
}

#[laravel::test]
async fn missing_api_key_returns_code_10_error(app: Application) -> laravel::Result<()> {
    for path in ["/rest/ping.view?f=json", "/rest/ping.view?f=json&apiKey=+&u=alice"] {
        app.get(path)
            .await
            .assert_ok()
            .assert_json_path("subsonic-response.status", "failed")
            .assert_json_path("subsonic-response.error.code", 10);
    }
    Ok(())
}

#[laravel::test]
async fn invalid_api_key_returns_code_40_error(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.get("/rest/ping.view?apiKey=not-a-real-key&f=json")
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.status", "failed")
        .assert_json_path("subsonic-response.error.code", 40)
        .assert_json_path("subsonic-response.error.message", "Wrong username or password.");

    // A repeated key is a list, not a key...
    let key = api_key(&user);
    app.get(format!("/rest/ping.view?apiKey={key}&apiKey={key}&f=json"))
        .await
        .assert_json_path("subsonic-response.error.code", 10);

    // `SubsonicCredentials` checks an `enc:` password before any sign-in...
    app.get(format!("/rest/ping.view?apiKey={key}&p=enc:xyz&f=json"))
        .await
        .assert_json_path("subsonic-response.error.code", 40);
    Ok(())
}

#[laravel::test]
async fn jsonp_wraps_response_in_valid_callback(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let response = app
        .get(format!(
            "/rest/ping.view?apiKey={}&f=jsonp&callback=myCallback",
            api_key(&user)
        ))
        .await;

    response.assert_ok().assert_header("content-type", "text/javascript; charset=utf-8");
    let body = response.text();
    assert!(body.starts_with("/**/myCallback({\"subsonic-response\":{"), "{body}");
    assert!(body.ends_with(");"), "{body}");
    Ok(())
}

#[laravel::test]
async fn jsonp_rejects_callback_with_xss_payload(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let response = app
        .get(format!(
            "/rest/ping.view?apiKey={}&f=jsonp&callback=%3C%2Fscript%3E%3Cscript%3Eevil()",
            api_key(&user)
        ))
        .await;

    assert!(!response.text().contains("<script>"));
    response
        .assert_ok()
        .assert_header("content-type", "application/json")
        .assert_json_path("subsonic-response.status", "failed")
        .assert_json_path("subsonic-response.error.code", 10);
    Ok(())
}

#[laravel::test]
async fn user_pending_deletion_is_rejected(app: Application) -> laravel::Result<()> {
    let user = User::factory()
        .state(|user, _| user.deletion_requested_at(now()))
        .create()
        .await?;

    app.get(format!("/rest/ping.view?f=json&apiKey={}", api_key(&user)))
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.error.code", 40);
    Ok(())
}

#[laravel::test]
async fn returns_valid_license_xml(app: Application) -> laravel::Result<()> {
    let user = User::factory()
        .state(|user, _| user.email("alice@example.com"))
        .create()
        .await?;

    let response = app.get(format!("/rest/getLicense.view?apiKey={}", api_key(&user))).await;

    response.assert_ok().assert_header("content-type", "application/xml");
    assert!(
        response
            .text()
            .contains("<license valid=\"true\" email=\"alice@example.com\"/>"),
        "{}",
        response.text()
    );
    Ok(())
}

#[laravel::test]
async fn returns_valid_license_json(app: Application) -> laravel::Result<()> {
    let user = User::factory()
        .state(|user, _| user.email("bob@example.com"))
        .create()
        .await?;

    app.get(format!("/rest/getLicense.view?apiKey={}&f=json", api_key(&user)))
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.status", "ok")
        .assert_json_path("subsonic-response.license.valid", true)
        .assert_json_path("subsonic-response.license.email", "bob@example.com");
    Ok(())
}

#[laravel::test]
async fn returns_single_music_folder(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.get(format!("/rest/getMusicFolders.view?apiKey={}&f=json", api_key(&user)))
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.status", "ok")
        .assert_json_path("subsonic-response.musicFolders.musicFolder.0.id", 1)
        .assert_json_path("subsonic-response.musicFolders.musicFolder.0.name", "Music");
    Ok(())
}

#[laravel::test]
async fn declares_supported_extensions(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let response = app
        .get(format!(
            "/rest/getOpenSubsonicExtensions.view?apiKey={}&f=json",
            api_key(&user)
        ))
        .await;

    response.assert_ok().assert_json_path("subsonic-response.status", "ok");
    let names: Vec<Value> = response.json()["subsonic-response"]["openSubsonicExtensions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|extension| extension["name"].clone())
        .collect();
    assert_eq!(names, [json!("apiKeyAuthentication"), json!("songLyrics")]);

    let xml = app
        .get(format!("/rest/getOpenSubsonicExtensions.view?apiKey={}", api_key(&user)))
        .await
        .text();
    assert!(
        xml.contains("<openSubsonicExtensions name=\"apiKeyAuthentication\"><versions>1</versions></openSubsonicExtensions>"),
        "{xml}"
    );
    Ok(())
}

#[laravel::test]
async fn returns_empty_now_playing(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let response = app
        .get(format!("/rest/getNowPlaying.view?apiKey={}&f=json", api_key(&user)))
        .await;

    response.assert_ok().assert_json_path("subsonic-response.status", "ok");
    assert!(response.text().contains("\"nowPlaying\":{}"), "{}", response.text());

    let xml = app
        .get(format!("/rest/getNowPlaying.view?apiKey={}", api_key(&user)))
        .await
        .text();
    assert!(xml.ends_with("><nowPlaying/></subsonic-response>\n"), "{xml}");
    Ok(())
}

/// `SubsonicApiKeyTest::keyIsStoredEncryptedWithHashForLookup`, with the hash keyed by `APP_KEY`
/// as written, `base64:` included.
#[laravel::test]
async fn key_is_stored_encrypted_with_hash_for_lookup(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let plaintext = api_key(&user);

    let (stored, hash) = db::table("users")
        .select(["subsonic_api_key", "subsonic_api_key_hash"])
        .filter(db::col("id").eq(user.id))
        .first::<(String, String)>()
        .await?
        .unwrap();

    assert_ne!(stored, plaintext);
    assert_eq!(hash, subsonic_auth::hash_api_key(&plaintext));

    let app_key = laravel::config().app.key.clone().unwrap();
    assert!(app_key.starts_with("base64:"));
    use hmac::{Hmac, KeyInit, Mac};
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(app_key.as_bytes()).unwrap();
    mac.update(plaintext.as_bytes());
    let expected: String = mac.finalize().into_bytes().iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(hash, expected);
    Ok(())
}

fn without_podcasts_and_radio() -> Application {
    app::testing::configure()
        .with_env("PODCASTS_ENABLED", "false")
        .with_env("RADIO_ENABLED", "false")
        .create()
}

#[laravel::test(app = without_podcasts_and_radio)]
async fn refuse_subsonic_endpoints_when_disabled(app: Application) -> laravel::Result<()> {
    let admin = User::factory().admin().create().await?;

    for endpoint in ["getPodcasts", "getInternetRadioStations"] {
        app.get(format!("/rest/{endpoint}.view?apiKey={}&f=json", api_key(&admin)))
            .await
            .assert_ok()
            .assert_json_path("subsonic-response.status", "failed")
            .assert_json_path("subsonic-response.error.code", 70);
    }
    Ok(())
}

/// A stand-in for the PHP app that answers any request with `subsonic-from-php`, and hands back the
/// request line it got.
async fn legacy() -> (String, tokio::sync::oneshot::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (sent, received) = tokio::sync::oneshot::channel();

    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buffer = vec![0; 8192];
        let read = socket.read(&mut buffer).await.unwrap();
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 17\r\nConnection: close\r\n\r\nsubsonic-from-php")
            .await
            .unwrap();
        socket.shutdown().await.unwrap();
        let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
        let _ = sent.send(request.lines().next().unwrap_or_default().to_owned());
    });

    (url, received)
}

/// Endpoints Rust doesn't serve yet, and username sign-ins, which PHP still checks, go on to PHP.
#[tokio::test]
async fn endpoints_and_sign_ins_rust_does_not_serve_reach_php() {
    for path in [
        "/rest/ping.view?u=alice&t=abc&s=salt&f=json",
        "/rest/ping.view?u=alice&p=enc:736563726574",
    ] {
        let (url, received) = legacy().await;
        let app = app::testing::configure().with_env("KOEL_LEGACY_URL", &url).create();

        let response = app.get(path).await;

        response.assert_ok();
        assert_eq!(response.text(), "subsonic-from-php");
        assert_eq!(received.await.unwrap(), format!("GET {path} HTTP/1.1"));
    }
}

fn with_php_down() -> Application {
    // Nothing listens on port 9 (discard) here...
    app::testing::configure()
        .with_env("KOEL_LEGACY_URL", "http://127.0.0.1:9")
        .create()
}

/// An endpoint Rust doesn't serve yet goes on to PHP once Rust has checked the credentials, which
/// it does for every endpoint, as PHP's middleware does before any controller.
#[laravel::test(app = with_php_down)]
async fn an_endpoint_rust_does_not_serve_reaches_php_once_signed_in(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    app.get(format!("/rest/getUser.view?apiKey={}&username=x", api_key(&user)))
        .await
        .assert_status(502);
    app.get("/rest/getUser.view?apiKey=wrong&f=json")
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.error.code", 40);
    app.get("/rest/stream.view")
        .await
        .assert_ok()
        .assert_header("content-type", "application/xml");
    Ok(())
}

#[test]
fn subsonic_exceptions_carry_their_codes_and_messages() {
    let cases = [
        (SubsonicError::data_not_found(None), 70, "The requested data was not found."),
        (SubsonicError::data_not_found(Some("Podcast not found.")), 70, "Podcast not found."),
        (SubsonicError::generic(None), 0, "A generic error occurred."),
        (SubsonicError::invalid_credentials(None), 40, "Wrong username or password."),
        (SubsonicError::required_parameter_missing(None), 10, "Required parameter is missing."),
        (SubsonicError::unsupported_album_list_type("byMood"), 0, "Unsupported album list type: byMood"),
    ];

    for (error, code, message) in cases {
        assert_eq!((error.code, error.message.as_str()), (code, message));
    }
}

#[test]
fn errors_map_to_subsonic_codes() {
    let code = |error: laravel::Error| subsonic_error_for(&error).map(|error| error.code);

    assert_eq!(code(laravel::abort_with(404, "")), Some(70));
    assert_eq!(code(laravel::abort_with(403, "")), Some(50));
    assert_eq!(
        subsonic_error_for(&laravel::abort_with(403, "")).unwrap().message,
        "User is not authorized for the given operation."
    );
    assert_eq!(code(SubsonicError::generic(None).into()), Some(0));
    assert_eq!(code(SubsonicError::new(42, "Custom message.").into()), Some(42));
    assert_eq!(code(laravel::Error::msg("boom")), None);
    assert_eq!(code(laravel::abort_with(401, "")), None);
}

#[test]
fn validation_errors_map_to_code_10() {
    let mut errors = laravel::validation::InvalidInput::new();
    errors.add("x", "required");

    assert_eq!(subsonic_error_for(&errors.into()).map(|error| error.code), Some(10));
}

/// PHP's `SubsonicResponse` and Rust's serializer send the same bytes for the same payloads, in
/// every format, ok and as an error.
#[laravel::test]
async fn the_serializer_renders_like_phps(_app: Application) -> laravel::Result<()> {
    let Some(legacy) = app::testing::legacy_php() else {
        return Ok(());
    };
    let payloads = json!([
        {},
        { "nowPlaying": {} },
        { "list": [], "skipped": null, "zero": 0, "no": false, "yes": true, "float": 2.5, "whole": 3.0 },
        { "musicFolders": { "musicFolder": [{ "id": 1, "name": "Mu & <sic> \"q\" 'a'\n\r\tz é 🎵 a/b" }] } },
        { "openSubsonicExtensions": [{ "name": "songLyrics", "versions": [1, 2] }] },
        { "albumInfo": { "notes": "Notes & <b>bold</b>\r\n", "musicBrainzId": null, "lastFmUrl": "https://x/y" } },
        { "artistInfo2": { "biography": "", "similarArtist": [{ "id": "a", "name": "B" }] } },
        { "lyrics": { "artist": "A", "title": "T", "value": "line 1\nline <2> & 3" } },
        { "items": [1, null, 3], "tail": [1, 2, null], "strings": ["a", "b & c"] },
        { "status": "overridden?", "playlist": { "entry": [{ "id": "s1", "title": "", "starred": "2026-01-01T00:00:00+00:00" }] } },
    ]);

    let output = std::process::Command::new("php")
        .current_dir(&legacy)
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/subsonic/serialize.php"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write as _;
            child.stdin.take().unwrap().write_all(payloads.to_string().as_bytes())?;
            child.wait_with_output()
        })
        .expect("php runs");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let php: Vec<serde_json::Map<String, Value>> = serde_json::from_slice(&output.stdout).unwrap();

    let formats = [
        ("xml", Format::Xml),
        ("json", Format::Json),
        ("jsonp", Format::Jsonp("cb.handlers[0]".into())),
        ("jsonp-invalid", Format::Jsonp("alert(1)".into())),
    ];
    let error = SubsonicError::new(42, "Nope & <no>");
    for (payload, php) in payloads.as_array().unwrap().iter().zip(php) {
        for (name, format) in &formats {
            for (kind, response) in [
                ("ok", response::ok(format, payload.clone())),
                ("error", response::error(format, &error)),
            ] {
                let content_type = response.headers()["content-type"].to_str().unwrap().to_owned();
                let body = axum::body::to_bytes(response.into_http().into_body(), usize::MAX).await.unwrap();
                let expected = &php[&format!("{name}/{kind}")];
                assert_eq!(
                    (content_type.as_str(), String::from_utf8_lossy(&body).as_ref()),
                    (expected[0].as_str().unwrap(), expected[1].as_str().unwrap()),
                    "{name}/{kind} of {payload}"
                );
            }
        }
    }
    Ok(())
}
