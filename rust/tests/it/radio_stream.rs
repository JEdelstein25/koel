//! Ports of tests/Feature/RadioStationNowPlayingTest.php, tests/Unit/Services/Radio/
//! RadioStreamServiceTest.php and RadioStreamProxyTest.php, tests/Integration/Services/Radio/
//! RadioStreamConnectorTest.php, SignedAudioUrlTest's two radio stream-url cases and
//! AuthTest::audioTokenStreamsRadioAsQueryParameter, on the real `radio.stream` route.

use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use app::models::{RadioStation, User};
use app::services::network::{Lookup, Network, Resolver};
use app::services::radio_stream;
use app::services::streamer::audio_url_signer;
use app::services::token_manager;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn send(app: &Application, path: &str, user: &User) -> laravel::Result<TestResponse> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;

    Ok(app.get(path).token(token).await)
}

/// `RadioStreamConnector::connectWithResolvedAddress`: every host resolves to `127.0.0.1`, which
/// the mock treats as public so the loopback responder can be reached.
struct LoopbackNetwork;

impl Resolver for LoopbackNetwork {
    fn lookup<'a>(&'a self, _host: &'a str) -> Lookup<'a> {
        Box::pin(async { Ok(vec![IpAddr::from(Ipv4Addr::LOCALHOST)]) })
    }

    fn is_public(&self, _ip: IpAddr) -> bool {
        true
    }
}

/// Resolves nothing, so `connect` gives up at once instead of dialing the factory's random URL.
struct NoNetwork;

impl Resolver for NoNetwork {
    fn lookup<'a>(&'a self, _host: &'a str) -> Lookup<'a> {
        Box::pin(async { Ok(vec![]) })
    }
}

/// One response per status from a loopback listener, then the requests it received, in order. The
/// PHP tests run their responder in a separate process because a synchronous `fopen` can't accept
/// while it connects; the async client and server here simply take turns.
async fn responder(statuses: &[u16]) -> (u16, tokio::task::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let statuses = statuses.to_vec();

    let requests = tokio::spawn(async move {
        let mut requests = Vec::new();
        for status in statuses {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0; 4096];
            let mut request = Vec::new();
            loop {
                let read = socket.read(&mut buffer).await.unwrap();
                request.extend_from_slice(&buffer[..read]);
                if read == 0 || find(&request, b"\r\n\r\n").is_some() {
                    break;
                }
            }
            requests.push(String::from_utf8_lossy(&request).to_string());
            socket
                .write_all(format!("HTTP/1.0 {status} Response\r\nContent-Type: audio/mpeg\r\n\r\n").as_bytes())
                .await
                .unwrap();
            socket.shutdown().await.unwrap();
        }
        requests
    });

    (port, requests)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

/// The ICY payload of `RadioStreamProxyTest`: five audio bytes, then a 3-byte length byte and a
/// 48-byte zero-padded metadata block, then five more.
fn icy_payload() -> Vec<u8> {
    let mut metadata = b"StreamTitle='Daft Punk - Around the World';".to_vec();
    metadata.resize(48, 0);

    let mut payload = b"audio".to_vec();
    payload.push(3);
    payload.extend(metadata);
    payload.extend(b"music");

    payload
}

/// Serves `body` at the URL the station will name, in `piece`-byte pieces, with the headers.
/// HTTP/1.0's length is the end of the connection, so no Content-Length is sent.
async fn icy_server(response_head: &str, body: &[u8], piece: usize) -> (u16, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let response_head = response_head.to_owned();
    let body = body.to_vec();

    let served = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buffer = [0; 4096];
        loop {
            let read = socket.read(&mut buffer).await.unwrap();
            if read == 0 || find(&buffer[..read], b"\r\n\r\n").is_some() {
                break;
            }
        }
        socket.write_all(response_head.as_bytes()).await.unwrap();
        for piece in body.chunks(piece.max(1)) {
            socket.write_all(piece).await.unwrap();
            socket.flush().await.unwrap();
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        socket.shutdown().await.unwrap();
    });

    (port, served)
}

fn app_with_loopback() -> Application {
    let app = app::testing::configure().with_env("APP_URL", "http://localhost").create();
    app.swap(Network::with_resolver(LoopbackNetwork));

    app
}

// RadioStationNowPlayingTest

#[laravel::test]
async fn get_now_playing(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let station = create!(RadioStation::factory() { user: &user }).await?;
    radio_stream::metadata::cache(&station, "Artist - Great Song").await?;

    send(&app, &format!("/api/radio/stations/{}/now-playing", station.id), &user)
        .await?
        .assert_ok()
        .assert_json_fragment(json!({ "stream_title": "Artist - Great Song" }));

    Ok(())
}

#[laravel::test]
async fn get_now_playing_when_no_cached_data(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let station = create!(RadioStation::factory() { user: &user }).await?;

    send(&app, &format!("/api/radio/stations/{}/now-playing", station.id), &user)
        .await?
        .assert_ok()
        .assert_json(json!({ "stream_title": Value::Null, "updated_at": Value::Null }));

    Ok(())
}

#[laravel::test]
async fn cannot_get_now_playing_for_inaccessible_station(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    // The factory's stations are private, so another user's is inaccessible.
    let station = RadioStation::factory().create().await?;

    send(&app, &format!("/api/radio/stations/{}/now-playing", station.id), &user)
        .await?
        .assert_forbidden();

    Ok(())
}

// SignedAudioUrlTest::fetchRadioStationStreamUrl and cannotFetchStreamUrlForInaccessibleRadioStation

#[laravel::test]
async fn fetch_radio_station_stream_url(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let station = create!(RadioStation::factory() { user: &user }).await?;

    let url = send(&app, &format!("/api/radio/stations/{}/stream-url", station.id), &user)
        .await?
        .assert_ok()
        .json()["url"]
        .as_str()
        .unwrap()
        .to_owned();

    assert!(url.contains(&format!("radio/stream/{}?", station.id)), "{url}");
    assert!(url.contains("signature="), "{url}");

    Ok(())
}

#[laravel::test]
async fn cannot_fetch_stream_url_for_inaccessible_radio_station(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let station = RadioStation::factory().create().await?;

    send(&app, &format!("/api/radio/stations/{}/stream-url", station.id), &user)
        .await?
        .assert_forbidden();

    Ok(())
}

// AuthTest::audioTokenStreamsRadioAsQueryParameter, with the service reached rather than mocked:
// the connection to the station's unreachable URL fails, which answers an empty streamed 200.

#[laravel::test]
async fn audio_token_streams_radio_as_query_parameter(app: Application) -> laravel::Result<()> {
    app.swap(Network::with_resolver(NoNetwork));
    let user = User::factory().create().await?;
    let station = create!(RadioStation::factory() { user: &user }).await?;
    let token = token_manager::create_composite_token(&user).await?;

    app.get(format!("/radio/stream/{}?t={}", station.id, token.audio_token))
        .await
        .assert_ok();
    app.get(format!("/radio/stream/{}?t={}", station.id, token.audio_token))
        .header("accept", "application/json")
        .await
        .assert_ok();
    // Without a token, PHP's `abort(401)`.
    app.get(format!("/radio/stream/{}", station.id)).await.assert_unauthorized();

    Ok(())
}

// RadioStreamServiceTest

#[laravel::test]
async fn parse_icy_metadata_extracts_stream_title(_app: Application) -> laravel::Result<()> {
    let parsed = radio_stream::metadata::parse_icy_block(b"StreamTitle='Artist - Song Title';StreamUrl='';");

    assert_eq!(parsed.as_deref(), Some("Artist - Song Title"));
    Ok(())
}

#[laravel::test]
async fn parse_icy_metadata_returns_null_for_empty_title(_app: Application) -> laravel::Result<()> {
    assert_eq!(radio_stream::metadata::parse_icy_block(b"StreamTitle='';StreamUrl='';"), None);
    Ok(())
}

#[laravel::test]
async fn parse_icy_metadata_returns_null_for_no_match(_app: Application) -> laravel::Result<()> {
    assert_eq!(radio_stream::metadata::parse_icy_block(b"no metadata here"), None);
    Ok(())
}

#[laravel::test]
async fn cache_and_get_metadata(_app: Application) -> laravel::Result<()> {
    let station = RadioStation::factory().create().await?;

    radio_stream::metadata::cache(&station, "Now Playing - Track").await?;
    let cached = radio_stream::metadata::get_cached(&station).await?;

    assert_eq!(cached.stream_title.as_deref(), Some("Now Playing - Track"));
    assert!(cached.updated_at.is_some());
    Ok(())
}

#[laravel::test]
async fn get_cached_metadata_returns_default_when_empty(_app: Application) -> laravel::Result<()> {
    let station = RadioStation::factory().create().await?;
    laravel::cache::forget(&radio_stream::metadata::cache_key(&station)).await?;

    let cached = radio_stream::metadata::get_cached(&station).await?;
    assert_eq!(cached.stream_title, None);
    assert_eq!(cached.updated_at, None);
    Ok(())
}

// RadioStreamProxyTest

#[laravel::test]
async fn read_the_whole_metadata_block_when_the_stream_delivers_it_in_pieces(_app: Application) -> laravel::Result<()> {
    let station = RadioStation::factory().create().await?;

    // `TrickleStream` hands out at most 3 bytes per read.
    let pieces: Vec<Option<Vec<u8>>> = icy_payload().chunks(3).map(|piece| Some(piece.to_vec())).collect();
    let output = radio_stream::testing::pump_pieces(&station, pieces, 5).await?;

    assert_eq!(output, b"audiomusic");
    assert_eq!(
        radio_stream::metadata::get_cached(&station).await?.stream_title.as_deref(),
        Some("Daft Punk - Around the World"),
    );
    Ok(())
}

// RadioStreamConnectorTest

#[laravel::test]
async fn connect_refuses_unsafe_url(_app: Application) -> laravel::Result<()> {
    // A loopback URL resolves to no public address, so `connect` gives up: `Ok(None)`.
    assert!(radio_stream::connect("http://127.0.0.1/stream").await?.is_none());
    Ok(())
}

#[laravel::test]
async fn connects_to_the_validated_address_rather_than_resolving_again(app: Application) -> laravel::Result<()> {
    app.swap(Network::with_resolver(LoopbackNetwork));
    let (port, requests) = responder(&[200]).await;
    let stream = radio_stream::connect(&format!("http://rebind.test:{port}/stream")).await?;

    assert!(stream.is_some());
    let requests = requests.await.unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].contains("GET /stream"), "{}", requests[0]);
    assert!(requests[0].contains(&format!("host: rebind.test:{port}")), "{}", requests[0]);
    assert!(requests[0].contains("icy-metadata: 1"), "{}", requests[0]);

    Ok(())
}

#[laravel::test]
async fn retries_without_icy_metadata_when_the_station_rejects_it(app: Application) -> laravel::Result<()> {
    app.swap(Network::with_resolver(LoopbackNetwork));
    let (port, requests) = responder(&[400, 200]).await;
    let stream = radio_stream::connect(&format!("http://rebind.test:{port}/stream")).await?;

    assert!(stream.is_some());
    let requests = requests.await.unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].contains("icy-metadata: 1"), "{}", requests[0]);
    assert!(!requests[1].contains("icy-metadata"), "{}", requests[1]);
    assert!(requests[1].contains(&format!("host: rebind.test:{port}")), "{}", requests[1]);

    Ok(())
}

// The stream route end to end against the ICY responder: audio with the metadata stripped, and
// the whole payload where the server names no `icy-metaint`.

#[laravel::test(app = app_with_loopback)]
async fn stream_the_station_with_the_metadata_stripped(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let (port, _served) = icy_server(
        "HTTP/1.0 200 OK\r\nContent-Type: audio/mpeg\r\nicy-metaint: 5\r\n\r\n",
        &icy_payload(),
        3,
    )
    .await;
    let station = create!(RadioStation::factory() {
        user: &user,
        url: format!("http://rebind.test:{port}/stream"),
    })
    .await?;

    let url = audio_url_signer::sign_radio_stream_url(&station, &user);
    let response = app.get(url.strip_prefix("http://localhost").expect("signed under APP_URL")).await;
    response.assert_ok();
    response.assert_header("content-type", "audio/mpeg");
    // Symfony's ResponseHeaderBag appends `private` to a Cache-Control that doesn't name it, on
    // PHP's side as here.
    response.assert_header("cache-control", "no-cache, no-store, private");
    assert_eq!(response.text(), "audiomusic");

    // The parsed title answers the now-playing route.
    assert_eq!(
        radio_stream::metadata::get_cached(&station).await?.stream_title.as_deref(),
        Some("Daft Punk - Around the World"),
    );
    Ok(())
}

#[laravel::test(app = app_with_loopback)]
async fn proxy_the_raw_stream_without_a_metaint_header(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let (port, _served) =
        icy_server("HTTP/1.0 200 OK\r\nContent-Type: audio/mpeg\r\n\r\n", &icy_payload(), 7).await;
    let station = create!(RadioStation::factory() {
        user: &user,
        url: format!("http://rebind.test:{port}/stream"),
    })
    .await?;

    let response = app.get(format!("/radio/stream/{}?t={}", station.id, token_manager::create_composite_token(&user).await?.audio_token)).await;
    response.assert_ok();
    // No `icy-metaint`, so `proxyRawStream` echoes everything, metadata blocks included.
    let text = response.text();
    assert_eq!(text.len(), icy_payload().len());
    assert!(text.starts_with("audio"));
    assert!(text.contains("StreamTitle='Daft Punk - Around the World';"));
    assert!(text.ends_with("music"));
    Ok(())
}
