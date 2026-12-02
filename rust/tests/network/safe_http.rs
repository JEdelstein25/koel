use std::sync::Arc;

use app::services::network::Network;
use app::services::safe_http::{SafeHttp, SafeHttpError};
use laravel::http::Method;
use laravel::http::client;
use laravel::testing::prelude::*;

use crate::support::{Fixture, Stub, found, ok};

fn safe_http(stub: Stub) -> SafeHttp {
    SafeHttp::new(Arc::new(Network::with_resolver(stub)))
}

fn assert_unsafe<T>(result: Result<T, SafeHttpError>, expected_url: &str) {
    match result {
        Err(SafeHttpError::UnsafeUrl { url }) => assert_eq!(url, expected_url),
        Err(error) => panic!("expected UnsafeUrl for {expected_url}, got {error}"),
        Ok(_) => panic!("expected UnsafeUrl for {expected_url}, got a response"),
    }
}

#[laravel::test]
async fn head_rejects_private_ip_literal(_app: Application) {
    let http = client::fake();

    assert_unsafe(
        safe_http(Stub::public()).head("http://127.0.0.1/admin").await,
        "http://127.0.0.1/admin",
    );
    http.assert_nothing_sent();
}

#[laravel::test]
async fn get_rejects_private_ip_literal(_app: Application) {
    let http = client::fake();
    let url = "http://169.254.169.254/latest/meta-data/";

    assert_unsafe(safe_http(Stub::public()).get(url).await, url);
    http.assert_nothing_sent();
}

#[laravel::test]
async fn head_rejects_redirect_to_private_host(_app: Application) {
    let http = client::fake()
        .with(
            "8.8.8.8/*",
            client::response()
                .status(302)
                .header("location", "http://127.0.0.1/admin"),
        )
        .with("*", 200);

    assert_unsafe(
        safe_http(Stub::public()).head("https://8.8.8.8/feed").await,
        "http://127.0.0.1/admin",
    );
    http.assert_sent_count(1);
    http.assert_not_sent(|request| request.url().contains("127.0.0.1"));
}

#[laravel::test]
async fn head_follows_redirects_across_public_hosts_with_its_headers(_app: Application) {
    let http = client::fake()
        .with(
            "8.8.8.8/*",
            client::response()
                .status(302)
                .header("location", "https://1.1.1.1/feed"),
        )
        .with("1.1.1.1/*", 200);

    let response = safe_http(Stub::public())
        .with_headers([("user-agent", "Koel/test")])
        .head("https://8.8.8.8/feed")
        .await
        .unwrap();

    assert!(response.successful());
    assert_eq!(response.url(), "https://1.1.1.1/feed");
    http.assert_sent(|request| {
        request.method() == Method::HEAD
            && request.url() == "https://1.1.1.1/feed"
            && request.has_header("user-agent", "Koel/test")
    });
}

#[laravel::test]
async fn a_relative_redirect_resolves_against_the_current_url_and_is_checked(_app: Application) {
    let _http = client::fake()
        .with(
            "feeds.test/old",
            client::response().status(301).header("location", "/new"),
        )
        .with("feeds.test/new", "ok");

    let response = safe_http(Stub::public()).get("https://feeds.test/old").await.unwrap();

    assert_eq!(response.text(), "ok");
    assert_eq!(response.url(), "https://feeds.test/new");
}

#[laravel::test]
async fn a_see_other_redirect_turns_post_into_get(_app: Application) {
    let http = client::fake()
        .with(
            "8.8.8.8/form",
            client::response().status(303).header("location", "/done"),
        )
        .with("8.8.8.8/done", 200);

    safe_http(Stub::public())
        .send(Method::POST, "https://8.8.8.8/form")
        .await
        .unwrap();

    http.assert_sent(|request| request.method() == Method::GET && request.url() == "https://8.8.8.8/done");
}

#[laravel::test]
async fn stops_after_five_redirects(_app: Application) {
    let http = client::fake().with("8.8.8.8/*", client::response().status(302).header("location", "/again"));

    let result = safe_http(Stub::public()).get("https://8.8.8.8/start").await;

    assert!(
        matches!(result, Err(SafeHttpError::Redirect { .. })),
        "{:?}",
        result.err()
    );
    http.assert_sent_count(6);
}

#[laravel::test]
async fn refuses_a_redirect_to_a_non_http_scheme(_app: Application) {
    let _http = client::fake().with(
        "8.8.8.8/*",
        client::response().status(302).header("location", "file:///etc/passwd"),
    );

    let result = safe_http(Stub::public()).get("https://8.8.8.8/feed").await;

    assert!(
        matches!(result, Err(SafeHttpError::Redirect { .. })),
        "{:?}",
        result.err()
    );
}

#[laravel::test]
async fn a_rebound_second_dns_answer_is_never_dialed(_app: Application) {
    // The first, checked answer is 127.0.0.2 (trusted here as the "public" address). Any later
    // lookup answers 127.0.0.1, where another server listens on the same port.
    let checked = Fixture::start("127.0.0.2", 0, ok("checked")).await;
    let rebound = Fixture::start("127.0.0.1", checked.address.port(), ok("rebound")).await;
    let stub = Stub::default()
        .answer("podcast.test", &[&["127.0.0.2"], &["127.0.0.1"]])
        .trust("127.0.0.2")
        .trust("127.0.0.1");

    let response = safe_http(stub.clone()).get(&checked.url("podcast.test")).await.unwrap();

    assert_eq!(response.text(), "checked");
    assert_eq!(stub.lookups(), ["podcast.test"]);
    assert_eq!(rebound.hits(), 0);
    assert!(checked.requests.lock().unwrap()[0].contains(&format!("host: podcast.test:{}", checked.address.port())));
}

#[laravel::test]
async fn pins_every_checked_address_of_a_host(_app: Application) {
    // Nothing listens on 127.0.0.2, so the connection must fall through to 127.0.0.3.
    let server = Fixture::start("127.0.0.3", 0, ok("second")).await;
    let stub = Stub::default()
        .answer("podcast.test", &[&["127.0.0.2", "127.0.0.3"]])
        .trust("127.0.0.2")
        .trust("127.0.0.3");

    let response = safe_http(stub).get(&server.url("podcast.test")).await.unwrap();

    assert_eq!(response.text(), "second");
}

#[laravel::test]
async fn a_redirect_to_the_metadata_address_is_refused(_app: Application) {
    let server = Fixture::start("127.0.0.2", 0, found("http://169.254.169.254/latest/meta-data/")).await;

    let result = safe_http(Stub::default().trust("127.0.0.2"))
        .get(&server.url("127.0.0.2"))
        .await;

    assert_unsafe(result, "http://169.254.169.254/latest/meta-data/");
    assert_eq!(server.hits(), 1);
}

#[laravel::test]
async fn a_redirect_to_a_host_that_resolves_privately_is_refused(_app: Application) {
    let server = Fixture::start("127.0.0.2", 0, found("http://internal.test/admin")).await;
    let stub = Stub::default()
        .answer("internal.test", &[&["10.0.0.5"]])
        .trust("127.0.0.2");

    assert_unsafe(
        safe_http(stub).get(&server.url("127.0.0.2")).await,
        "http://internal.test/admin",
    );
}

#[laravel::test]
async fn download_writes_the_body_to_the_sink(_app: Application) {
    let server = Fixture::start("127.0.0.2", 0, ok("episode audio")).await;
    let directory = tempfile::tempdir().unwrap();
    let sink = directory.path().join("episode.mp3");

    let status = safe_http(Stub::default().trust("127.0.0.2"))
        .download(&server.url("127.0.0.2"), &sink)
        .await
        .unwrap();

    assert_eq!(status, 200);
    assert_eq!(std::fs::read_to_string(sink).unwrap(), "episode audio");
}

#[laravel::test]
async fn get_as_stream_rejects_a_private_host_before_connecting(_app: Application) {
    let server = Fixture::start("127.0.0.2", 0, ok("secret")).await;

    let result = safe_http(Stub::public()).get_as_stream(&server.url("127.0.0.2")).await;

    assert_unsafe(result, &server.url("127.0.0.2"));
    assert_eq!(server.hits(), 0);
}
