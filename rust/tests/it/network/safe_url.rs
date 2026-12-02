use app::rules::SafeUrl;
use app::services::network::Network;
use laravel::http::client;
use laravel::testing::prelude::*;
use laravel::validation::{Validate, ValidationError};

use super::support::Stub;

#[derive(Validate)]
struct Input {
    #[validate(SafeUrl)]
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

/// Like the PHP tests' `FakeNetwork`, every host name resolves to a public address.
fn fake_network(app: &Application) {
    app.swap(Network::with_resolver(Stub::public()));
}

#[laravel::test]
async fn rejects_private_ip_addresses(app: Application) {
    fake_network(&app);

    for url in [
        "http://127.0.0.1/feed",
        "http://10.0.0.1/feed",
        "http://192.168.1.1/feed",
        "http://172.16.0.1/feed",
    ] {
        assert_eq!(
            check(url).await.as_deref(),
            Some("The url must point to a public URL."),
            "{url}"
        );
    }
}

#[laravel::test]
async fn rejects_loopback_address_without_sending_anything(app: Application) {
    fake_network(&app);
    let http = client::fake();

    assert!(check("http://127.0.0.1/feed").await.is_some());
    assert!(check("http://[::1]/feed").await.is_some());
    http.assert_nothing_sent();
}

#[laravel::test]
async fn rejects_octal_encoded_loopback(app: Application) {
    fake_network(&app);
    let http = client::fake();

    assert!(check("http://0177.0.0.1/feed").await.is_some());
    http.assert_nothing_sent();
}

#[laravel::test]
async fn rejects_non_http_schemes(app: Application) {
    fake_network(&app);

    for url in [
        "ftp://example.com/feed",
        "file:///etc/passwd",
        "gopher://example.com/feed",
        "example.com/feed",
    ] {
        assert_eq!(
            check(url).await.as_deref(),
            Some("The url must use HTTP or HTTPS."),
            "{url}"
        );
    }
}

#[laravel::test]
async fn rejects_urls_with_no_host(app: Application) {
    fake_network(&app);
    let _http = client::fake();

    assert!(check("http:///path").await.is_some());
}

#[laravel::test]
async fn accepts_public_urls(app: Application) {
    fake_network(&app);
    let _http = client::fake();

    assert_eq!(check("https://8.8.8.8/feed").await, None);
    assert_eq!(check("http://1.1.1.1/feed.xml").await, None);
    assert_eq!(check("https://podcasts.example.com/feed.xml").await, None);
}

#[laravel::test]
async fn falls_back_to_a_streamed_get_when_head_fails(app: Application) {
    fake_network(&app);
    let http = client::fake().with(
        "8.8.8.8/*",
        client::sequence().push(client::failed_connection()).push(200),
    );

    assert_eq!(check("https://8.8.8.8/stream").await, None);
    http.assert_sent_count(2);
}

#[laravel::test]
async fn rejects_unreachable_urls(app: Application) {
    fake_network(&app);
    let _http = client::fake().with("*", client::failed_connection());

    assert_eq!(
        check("https://8.8.8.8/feed").await.as_deref(),
        Some("The url couldn't be reached.")
    );
}

#[laravel::test]
async fn rejects_urls_redirecting_to_private_host(app: Application) {
    fake_network(&app);
    let http = client::fake()
        .with(
            "8.8.8.8/*",
            client::response()
                .status(302)
                .header("location", "http://127.0.0.1/admin"),
        )
        .with("*", 200);

    assert_eq!(
        check("https://8.8.8.8/feed").await.as_deref(),
        Some("The url must point to a public URL.")
    );
    http.assert_not_sent(|request| request.url().contains("127.0.0.1"));
}
