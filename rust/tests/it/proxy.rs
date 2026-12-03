//! The front door: a request Rust has no route for reaches PHP as the client sent it, and PHP's
//! response comes back unchanged.

use laravel::testing::prelude::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

/// A stand-in for the PHP app that records the first request it gets, byte for byte, and answers
/// it with `response`.
async fn legacy(response: &'static str) -> (String, oneshot::Receiver<Vec<u8>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (sent, received) = oneshot::channel();

    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut buffer = [0; 4096];
        loop {
            let read = socket.read(&mut buffer).await.unwrap();
            request.extend_from_slice(&buffer[..read]);
            if let Some(end) = find(&request, b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                let length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .map_or(0, |length| length.trim().parse::<usize>().unwrap());
                if request.len() >= end + 4 + length || read == 0 {
                    break;
                }
            }
        }
        socket.write_all(response.as_bytes()).await.unwrap();
        socket.shutdown().await.unwrap();
        let _ = sent.send(request);
    });

    (url, received)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

#[tokio::test]
async fn unrouted_requests_reach_php_unchanged_and_come_back_unchanged() {
    let (url, received) = legacy(
        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-1/10\r\nX-Powered-By: PHP/8.4\r\n\
         Content-Length: 2\r\nConnection: close\r\n\r\nab",
    )
    .await;
    let app = app::testing::configure().with_env("KOEL_LEGACY_URL", &url).create();

    // A repeated key, an encoded space and a `_method` field: PHP reads all three from the raw
    // request, so none may be parsed, re-encoded or acted on here...
    let response = app
        .post("/rest/star.view?id=1&id=2&u=a%20b+c")
        .header("host", "parity.koel.test")
        .header("content-type", "application/x-www-form-urlencoded")
        .body("_method=PUT&id=3&id=4")
        .await;

    response.assert_status(206);
    response.assert_header("content-range", "bytes 0-1/10");
    response.assert_header("x-powered-by", "PHP/8.4");
    response.assert_header_missing("cache-control");
    assert_eq!(response.text(), "ab");

    let request = String::from_utf8(received.await.unwrap()).unwrap();
    let (head, body) = request.split_once("\r\n\r\n").unwrap();
    let lines: Vec<&str> = head.lines().collect();
    assert_eq!(lines[0], "POST /rest/star.view?id=1&id=2&u=a%20b+c HTTP/1.1");
    assert!(lines.contains(&"host: parity.koel.test"), "{head}");
    assert!(lines.contains(&"x-forwarded-host: parity.koel.test"), "{head}");
    assert!(lines.contains(&"x-forwarded-proto: http"), "{head}");
    assert!(lines.contains(&"x-forwarded-port: 80"), "{head}");
    assert_eq!(body, "_method=PUT&id=3&id=4");
}

/// Rust serves `GET`, `POST`, `PUT` and `DELETE api/me`, but its CORS preflight stays in PHP, as
/// does PHP's answer to a method it has no route for (such as the media browser's paths, which PHP
/// serves with one method each).
#[tokio::test]
async fn methods_rust_does_not_serve_on_a_path_it_serves_reach_php() {
    let cases = [
        ("/api/me", &["PATCH", "OPTIONS"][..]),
        ("/api/me/password", &["GET", "POST", "PATCH", "DELETE", "OPTIONS"]),
        ("/api/browse/folders", &["POST", "PUT", "PATCH", "DELETE", "OPTIONS"]),
        ("/api/songs/by-folders", &["GET", "PUT", "PATCH", "DELETE", "OPTIONS"]),
    ];
    for (path, methods) in cases {
        for &method in methods {
            let (url, received) = legacy("HTTP/1.1 418 I'm a teapot\r\nContent-Length: 3\r\n\r\nphp").await;
            let app = app::testing::configure().with_env("KOEL_LEGACY_URL", &url).create();

            let response = app.request(method.parse().unwrap(), path).await;

            response.assert_status(418);
            assert_eq!(response.text(), "php", "{method} {path}");
            let request = String::from_utf8(received.await.unwrap()).unwrap();
            assert!(request.starts_with(&format!("{method} {path} HTTP/1.1")), "{request}");
        }
    }
}

/// Rust's `GET api/songs/{song}` takes only a UUID, as PHP's route does, so PHP's other `songs/*`
/// paths, with or without a user, and the methods Rust doesn't serve on the song routes reach PHP.
#[tokio::test]
async fn php_keeps_its_paths_and_methods_beside_the_song_routes() {
    for (method, path) in [
        ("GET", "/api/songs/publicize"),
        ("GET", "/api/songs/0A23605-not-a-uuid"),
        ("GET", "/api/songs/01A23605-3830-739F-A79A-9E697D399C4D"),
        ("POST", "/api/songs/publicize"),
        ("GET", "/api/songs/privatize"),
        ("POST", "/api/songs"),
        ("PATCH", "/api/songs"),
        ("GET", "/api/songs/by-ids"),
        ("POST", "/api/queue/fetch"),
        ("POST", "/api/albums/some-album/songs"),
        // PHP's `public/storage`, where album covers and avatars are, not Laravel Rust's disk.
        ("GET", "/storage/images/cover.avif"),
    ] {
        let (url, received) = legacy("HTTP/1.1 418 I'm a teapot\r\nContent-Length: 3\r\n\r\nphp").await;
        let app = app::testing::configure().with_env("KOEL_LEGACY_URL", &url).create();

        let response = app.request(method.parse().unwrap(), path).await;

        response.assert_status(418);
        let request = String::from_utf8(received.await.unwrap()).unwrap();
        assert!(request.starts_with(&format!("{method} {path} HTTP/1.1")), "{request}");
    }
}

/// Turning clean URLs on must not turn PHP's remaining endpoints or static files into app pages.
#[tokio::test]
async fn clean_urls_leave_php_endpoints_and_files_on_the_proxy() {
    for (method, path) in [
        ("GET", "/api/not-a-thing"),
        ("GET", "/radio/stream/1"),
        ("GET", "/broadcasting/auth"),
        ("GET", "/sanctum/csrf-cookie"),
        ("GET", "/log-viewer"),
        ("GET", "/log-viewer/api/files"),
        ("GET", "/storage/images/cover.avif"),
        ("GET", "/img/favicon.ico"),
        ("GET", "/home/"),
        ("GET", "/re%6Dote"),
        ("GET", "/a//b"),
        ("GET", "/a/../remote"),
        ("POST", "/home"),
        ("DELETE", "/albums/1"),
    ] {
        let (url, received) = legacy("HTTP/1.1 404 Not Found\r\nContent-Length: 3\r\n\r\nphp").await;
        let app = app::testing::configure()
            .with_env("CLEAN_URLS_ENABLED", "true")
            .with_env("KOEL_DEMO", "true")
            .with_env("KOEL_LEGACY_URL", &url)
            .create();

        // The demo session middleware must not decrypt PHP's cookies or add its own to a proxy response.
        let response = app
            .request(method.parse().unwrap(), path)
            .header("cookie", "php_session=opaque%3Bvalue")
            .await;

        response.assert_status(404);
        response.assert_header_missing("set-cookie");
        assert_eq!(response.text(), "php", "{method} {path}");
        let request = String::from_utf8(received.await.unwrap()).unwrap();
        assert!(request.starts_with(&format!("{method} {path} HTTP/1.1")), "{request}");
        assert!(request.contains("cookie: php_session=opaque%3Bvalue\r\n"), "{request}");
    }
}

#[tokio::test]
async fn subsonic_fallback_errors_stay_on_php_without_clean_urls() {
    let (url, received) = legacy("HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nphp").await;
    let app = app::testing::configure()
        .with_env("CLEAN_URLS_ENABLED", "false")
        .with_env("KOEL_LEGACY_URL", &url)
        .create();

    assert_eq!(app.get("/rest/a/b").await.text(), "php");
    assert!(
        String::from_utf8(received.await.unwrap())
            .unwrap()
            .starts_with("GET /rest/a/b HTTP/1.1")
    );
}

#[tokio::test]
async fn php_being_down_is_a_bad_gateway() {
    // Nothing listens on port 9 (discard) here...
    let app = app::testing::configure()
        .with_env("KOEL_LEGACY_URL", "http://127.0.0.1:9")
        .create();

    app.get("/api/no-such-route").await.assert_status(502);
}
