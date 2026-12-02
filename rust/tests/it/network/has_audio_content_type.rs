use app::rules::HasAudioContentType;
use app::services::network::Network;
use laravel::http::client;
use laravel::testing::prelude::*;
use laravel::validation::{Validate, ValidationError};

use super::support::{Fixture, Stub};

#[derive(Validate)]
struct Input {
    #[validate(HasAudioContentType)]
    url: String,
}

/// The rule's error message, or `None` when the URL passes.
async fn check(url: &str) -> Option<String> {
    match (Input { url: url.to_owned() }).validate().await {
        Ok(()) => None,
        Err(ValidationError::Invalid(errors)) => Some(errors.errors()["url"][0].to_string()),
        Err(ValidationError::Failed(error)) => panic!("validation failed: {error}"),
    }
}

fn response(status: &str, content_type: Option<&str>) -> String {
    let content_type = content_type.map(|value| format!("Content-Type: {value}\r\n")).unwrap_or_default();

    format!("HTTP/1.1 {status}\r\n{content_type}Content-Length: 0\r\nConnection: close\r\n\r\n")
}

const NOT_RADIO: &str = "The url doesn't look like a valid radio station URL.";

#[laravel::test]
async fn accepts_an_audio_server_that_answers_head(app: Application) {
    app.swap(Network::with_resolver(radio_host()));
    let server = Fixture::start("127.0.0.2", 0, response("200 OK", Some("audio/mpeg"))).await;

    assert_eq!(check(&server.url("radio.test")).await, None);
    assert_eq!(server.hits(), 1);
    assert!(server.requests.lock().unwrap()[0].starts_with("HEAD "));
}

#[laravel::test]
async fn falls_back_to_a_streamed_get_with_icy_headers_when_head_is_refused(app: Application) {
    app.swap(Network::with_resolver(radio_host()));
    // A Shoutcast-style server: HEAD isn't allowed (and claims HTML), GET streams audio.
    let server = Fixture::serve("127.0.0.2", 0, |head| {
        if head.starts_with("HEAD ") {
            response("405 Method Not Allowed", Some("text/html"))
        } else {
            response("200 OK", Some("audio/aacp"))
        }
    })
    .await;

    assert_eq!(check(&server.url("radio.test")).await, None);

    let requests = server.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].starts_with("HEAD ") && !requests[0].to_lowercase().contains("icy-metadata"));
    assert!(requests[1].starts_with("GET ") && requests[1].to_lowercase().contains("icy-metadata: 1"));
}

#[laravel::test]
async fn the_get_fallback_reads_the_content_type_whatever_the_status(app: Application) {
    app.swap(Network::with_resolver(Stub::public()));
    let _http = client::fake().with(
        "1.1.1.1/*",
        client::sequence()
            .push(client::failed_connection())
            .push(client::response().status(500).header("Content-Type", "audio/aac")),
    );

    assert_eq!(check("https://1.1.1.1/stream").await, None);
}

#[laravel::test]
async fn rejects_a_text_html_url(app: Application) {
    app.swap(Network::with_resolver(radio_host()));
    let server = Fixture::start("127.0.0.2", 0, response("200 OK", Some("text/html; charset=UTF-8"))).await;

    assert_eq!(check(&server.url("radio.test")).await.as_deref(), Some(NOT_RADIO));
}

#[laravel::test]
async fn rejects_invalid_content_types(app: Application) {
    app.swap(Network::with_resolver(Stub::public()));

    // tests/Unit/Rules/HasAudioContentTypeTest.php's provider: text/html, none, and empty.
    for content_type in [Some("text/html"), None, Some("")] {
        let mut answer = client::response().status(200);
        if let Some(content_type) = content_type {
            answer = answer.header("Content-Type", content_type);
        }
        let _http = client::fake().with("*", answer);

        assert_eq!(
            check("https://example.com/stream").await.as_deref(),
            Some(NOT_RADIO),
            "{content_type:?}"
        );
    }
}

#[laravel::test]
async fn accepts_audio_content_type(app: Application) {
    app.swap(Network::with_resolver(Stub::public()));
    let _http = client::fake().with("*", client::response().status(200).header("Content-Type", "audio/mpeg"));

    assert_eq!(check("https://example.com/stream").await, None);
}

#[laravel::test]
async fn rejects_an_unreachable_host(app: Application) {
    // Nothing listens on 127.0.0.2 at this port: HEAD and GET both fail to connect.
    app.swap(Network::with_resolver(radio_host()));
    let port = std::net::TcpListener::bind("127.0.0.2:0").unwrap().local_addr().unwrap().port();

    assert_eq!(
        check(&format!("http://radio.test:{port}/stream")).await.as_deref(),
        Some("The url couldn't be reached.")
    );
}

#[laravel::test]
async fn rejects_a_host_that_does_not_resolve(app: Application) {
    app.swap(Network::with_resolver(Stub::default()));

    assert_eq!(
        check("http://nowhere.test/stream").await.as_deref(),
        Some("The url must point to a public URL.")
    );
}

#[laravel::test]
async fn rejects_stream_redirecting_to_private_host_without_falling_back(app: Application) {
    app.swap(Network::with_resolver(Stub::public()));
    let http = client::fake()
        .with(
            "public.example.com/*",
            client::response().status(302).header("Location", "http://127.0.0.1/stream"),
        )
        .with("*", 200);

    assert_eq!(
        check("https://public.example.com/stream").await.as_deref(),
        Some("The url must point to a public URL.")
    );
    http.assert_not_sent(|request| request.url().contains("127.0.0.1"));
    // An unsafe URL is blocked, not HEAD-incompatible: no GET fallback.
    http.assert_sent_count(1);
}

/// `radio.test` resolves to 127.0.0.2, which counts as public, so a loopback fixture server
/// stands in for a radio host.
fn radio_host() -> Stub {
    Stub::default().answer("radio.test", &[&["127.0.0.2"]]).trust("127.0.0.2")
}
