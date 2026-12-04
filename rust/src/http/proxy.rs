//! The front door: PHP (`KOEL_LEGACY_URL`) still serves routes not yet registered in Rust and its
//! public files. Other web paths reach Rust's clean-URL fallback. Both keep one origin for the
//! Vue app and Subsonic clients while sections move routes over.
//!
//! The request reaches PHP as the client sent it: the raw path and query string (Subsonic clients
//! repeat keys, which PHP reads from the raw `QUERY_STRING`), the method, every header including
//! `Host`, and the body bytes. PHP's response comes back as PHP sent it. Both bodies stream, so
//! songs, downloads and uploads aren't held in memory. Only hop-by-hop headers are dropped, and
//! `X-Forwarded-*` describe the client's request, which PHP trusts from private addresses
//! (config/trustedproxy.php).

use std::net::SocketAddr;
use std::sync::LazyLock;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::Version;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use laravel::config::Config;
use laravel::cookie::EncryptCookies;
use laravel::http::middleware::{LimitBody, LimitUploads, Timeout};
use laravel::http::{Method, Next, Request, Response, StatusCode, header, middleware};
use laravel::routing::Router;
use laravel::session::StartSession;

use crate::config::koel::Koel;
use crate::http::handlers::app_shell;
use crate::http::middleware::add_request_context;

static CLIENT: LazyLock<Client<HttpConnector, Body>> =
    LazyLock::new(|| Client::builder(TokioExecutor::new()).build_http());

/// Headers that describe one connection, not the request, so a proxy doesn't forward them.
const HOP_BY_HOP: [&str; 8] = [
    "connection",
    "keep-alive",
    "proxy-connection",
    "proxy-authenticate",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// Marks a response that PHP sent, which koel's middleware must leave alone, with the headers PHP
/// sent, which `php_responses` puts back after the middleware of a Rust route that handed the
/// request to PHP (such as [`php_unless_song_uuid`] on `GET api/songs/{song}`, which PHP's
/// `songs/favorites` and friends match) added their own.
#[derive(Clone)]
pub struct Proxied(pub header::HeaderMap);

/// The method the client sent, before Laravel Rust's `SpoofMethods` turns a `POST` with `_method`
/// into a `PUT`, `PATCH` or `DELETE`. PHP spoofs it again itself.
#[derive(Clone)]
struct ClientMethod(Method);

/// Paths Rust serves only some methods of, with those methods, such as `api/me` (`PATCH` is PHP's
/// 405), or the 405 of a path PHP serves with only the methods Rust took. The router
/// answers a method a path has no route for with its own 405 instead of falling back, so the other
/// methods are sent to PHP here, which answers them as before: CORS preflights, PHP's 404 for a
/// `GET` of a path it has only other routes on, and its own 405s. A `GET` route answers `HEAD` too.
const SERVED_BY_RUST: &[(&str, &[Method])] = &[
    ("/api/me", &[Method::GET, Method::POST, Method::PUT, Method::DELETE]),
    ("/api/me/preferences", &[Method::PATCH]),
    ("/api/me/equalizer-presets", &[Method::POST]),
    ("/api/me/equalizer-presets/{id}", &[Method::DELETE]),
    ("/api/email-change/confirm/{user}", &[Method::POST]),
    ("/api/me/otp", &[Method::POST]),
    ("/api/me/subsonic-api-key/regenerate", &[Method::POST]),
    ("/api/me/two-factor-challenge", &[Method::POST]),
    ("/api/me/two-factor", &[Method::POST, Method::DELETE]),
    ("/api/me/two-factor/confirm", &[Method::POST]),
    ("/api/me/two-factor/recovery-codes", &[Method::POST]),
    ("/api/users", &[Method::GET, Method::POST]),
    ("/api/user", &[Method::GET, Method::POST]),
    ("/api/users/{user}", &[Method::PUT, Method::PATCH, Method::DELETE]),
    ("/api/user/{user}", &[Method::PUT, Method::PATCH, Method::DELETE]),
    ("/api/invitations", &[Method::GET, Method::POST, Method::DELETE]),
    ("/api/invitations/accept", &[Method::POST]),
    ("/api/me/passkey-login-options", &[Method::GET]),
    ("/api/me/passkey-login", &[Method::POST]),
    ("/api/me/passkeys", &[Method::GET, Method::POST]),
    ("/api/me/passkeys/confirmation-options", &[Method::GET]),
    ("/api/me/passkeys/registration-options", &[Method::POST]),
    ("/api/me/passkeys/{passkey}", &[Method::DELETE]),
    ("/api/one-time-token", &[Method::GET]),
    ("/api/me/password", &[Method::PUT]),
    ("/api/me/sessions/others", &[Method::DELETE]),
    ("/api/forgot-password", &[Method::POST]),
    ("/api/reset-password", &[Method::POST]),
    ("/api/me/library-statistics", &[Method::GET]),
    ("/api/me/listening-statistics", &[Method::GET]),
    ("/api/data", &[Method::GET]),
    ("/api/browse/folders", &[Method::GET]),
    ("/api/browse/songs", &[Method::GET]),
    ("/api/songs/in-folder", &[Method::GET]),
    ("/api/songs/by-folders", &[Method::POST]),
    ("/api/songs/hidden", &[Method::GET]),
    ("/api/songs/hide", &[Method::POST]),
    ("/api/songs/unhide", &[Method::POST]),
    ("/api/listenbrainz/token", &[Method::POST, Method::DELETE]),
    ("/api/songs/{song}/scrobble", &[Method::POST]),
    ("/api/songs/{song}/play-url", &[Method::GET]),
    ("/api/songs/{song}/download-url", &[Method::GET]),
    ("/api/lastfm/authorization-url", &[Method::GET]),
    ("/api/lastfm/session-key", &[Method::POST]),
    ("/api/lastfm/disconnect", &[Method::DELETE]),
    ("/", &[Method::GET]),
    ("/demo/new-session", &[Method::GET]),
    ("/api/demo/credits", &[Method::GET]),
    ("/remote", &[Method::GET]),
    ("/manifest.json", &[Method::GET]),
    ("/manifest-remote.json", &[Method::GET]),
    ("/lastfm/callback", &[Method::GET]),
    ("/auth/google/redirect", &[Method::GET]),
    ("/auth/google/callback", &[Method::GET]),
    ("/auth/oidc/redirect", &[Method::GET]),
    ("/auth/oidc/callback", &[Method::GET]),
    ("/itunes/song/{album}", &[Method::GET]),
    ("/play/{song_id}", &[Method::GET]),
    ("/play/{song_id}/{transcode}", &[Method::GET]),
    ("/play/{song_id}/{transcode}/{bit_rate}", &[Method::GET]),
    ("/download/songs", &[Method::GET]),
    ("/dropbox/authorize/{key}", &[Method::GET]),
    ("/api/settings/youtube", &[Method::PUT]),
    ("/api/licenses/activate", &[Method::POST]),
    ("/api/settings/ai", &[Method::PUT]),
    ("/api/ai/prompt", &[Method::POST]),
    ("/api/settings/media-path", &[Method::PUT]),
    ("/api/upload", &[Method::POST]),
    ("/api/upload/presign", &[Method::POST]),
    ("/api/upload/complete", &[Method::POST]),
    ("/api/duplicate-uploads", &[Method::GET, Method::POST, Method::DELETE]),
    (
        "/api/duplicate-uploads/{duplicateUpload}",
        &[Method::POST, Method::DELETE],
    ),
    ("/api/settings/branding", &[Method::PUT]),
    ("/api/youtube/search/song/{song}", &[Method::GET]),
    ("/api/radio/stations", &[Method::GET, Method::POST]),
    (
        "/api/radio/stations/{station}",
        &[Method::PUT, Method::PATCH, Method::DELETE],
    ),
    ("/api/radio/stations/{station}/now-playing", &[Method::GET]),
    ("/api/radio/stations/{station}/stream-url", &[Method::GET]),
    ("/radio/stream/{radio_station}", &[Method::GET]),
    ("/api/albums", &[Method::GET]),
    ("/api/albums/random", &[Method::GET]),
    ("/api/albums/{album}", &[Method::GET, Method::PUT, Method::PATCH]),
    ("/api/artists", &[Method::GET]),
    ("/api/artists/random", &[Method::GET]),
    ("/api/artists/{artist}", &[Method::GET, Method::PUT, Method::PATCH]),
    ("/api/artists/{artist}/albums", &[Method::GET]),
    ("/api/artists/{artist}/events", &[Method::GET]),
    ("/api/albums/{album}/information", &[Method::GET]),
    ("/api/artists/{artist}/information", &[Method::GET]),
    ("/api/genres", &[Method::GET]),
    ("/api/genres/{genre}", &[Method::GET]),
    ("/api/genres/{genre}/songs", &[Method::GET]),
    ("/api/genres/{genre}/songs/queue", &[Method::GET]),
    ("/api/songs/{song}/rating", &[Method::PUT]),
    ("/api/podcasts", &[Method::GET, Method::POST]),
    ("/api/podcasts/{podcast}", &[Method::GET]),
    ("/api/podcasts/{podcast}/episodes", &[Method::GET]),
    ("/api/podcasts/{podcast}/subscriptions", &[Method::DELETE]),
    ("/api/podcasts/{podcast}/rating", &[Method::PUT]),
    ("/api/albums/{album}/rating", &[Method::PUT]),
    ("/api/artists/{artist}/rating", &[Method::PUT]),
    ("/api/interaction/play", &[Method::POST]),
    ("/api/songs/recently-played", &[Method::GET]),
    ("/api/themes", &[Method::GET, Method::POST]),
    ("/api/themes/{theme}", &[Method::DELETE]),
    ("/api/playlist-folders", &[Method::GET, Method::POST]),
    (
        "/api/playlist-folders/{playlistFolder}",
        &[Method::PUT, Method::PATCH, Method::DELETE],
    ),
    (
        "/api/playlist-folders/{playlistFolder}/playlists",
        &[Method::POST, Method::DELETE],
    ),
    ("/api/playlists", &[Method::GET, Method::POST]),
    (
        "/api/playlists/{playlist}",
        &[Method::PUT, Method::PATCH, Method::DELETE],
    ),
    (
        "/api/playlists/{playlist}/songs",
        &[Method::GET, Method::POST, Method::DELETE],
    ),
    ("/api/playlists/{playlist}/songs/move", &[Method::POST]),
    ("/api/playlists/{playlist}/collaborators/invite", &[Method::POST]),
    ("/api/playlists/collaborators/accept", &[Method::POST]),
    (
        "/api/playlists/{playlist}/collaborators",
        &[Method::GET, Method::DELETE],
    ),
    ("/api/favorites/toggle", &[Method::POST]),
    ("/api/favorites/move", &[Method::POST]),
    ("/api/favorites", &[Method::POST, Method::DELETE]),
    ("/api/interaction/like", &[Method::POST]),
    ("/api/interaction/batch/like", &[Method::POST]),
    ("/api/interaction/batch/unlike", &[Method::POST]),
    ("/api/songs/favorite", &[Method::GET]),
    ("/api/songs/favorites", &[Method::GET]),
    ("/api/os/s3/song", &[Method::POST, Method::DELETE]),
    ("/api/queue/state", &[Method::GET, Method::PUT]),
    ("/api/queue/playback-status", &[Method::PUT]),
    // The Subsonic dispatch (`app::http::subsonic`)...
    ("/rest/{endpoint}", &[Method::GET, Method::POST]),
    ("/api/broadcasting/auth", &[Method::POST]),
    ("/api/songs/{song}/waveform", &[Method::GET]),
    ("/api/embed-options", &[Method::POST]),
    ("/api/embeds/resolve", &[Method::POST]),
    ("/api/embeds/{embed}/{options}", &[Method::GET]),
    ("/embeds/{embed}/stream/{song}/{options}", &[Method::GET]),
    ("/api/songs", &[Method::GET, Method::PUT, Method::DELETE]),
    ("/api/songs/publicize", &[Method::PUT]),
    ("/api/songs/privatize", &[Method::PUT]),
    // `songs/{song}` also matches PHP's other `songs/*` paths, such as `POST songs/hide`.
    ("/api/songs/{song}", &[Method::GET]),
    ("/api/songs/by-ids", &[Method::POST]),
    ("/api/queue/fetch", &[Method::GET]),
    ("/api/overview", &[Method::GET]),
    ("/api/albums/{album}/songs", &[Method::GET]),
    ("/api/artists/{artist}/songs", &[Method::GET]),
    ("/api/search", &[Method::GET]),
    ("/api/search/songs", &[Method::GET]),
    ("/api/search/albums", &[Method::GET]),
    ("/api/search/artists", &[Method::GET]),
];

const METHODS: [Method; 6] = [
    Method::GET,
    Method::POST,
    Method::PUT,
    Method::PATCH,
    Method::DELETE,
    Method::OPTIONS,
];

pub fn routes(route: &mut Router, config: &Config) {
    for &(path, served) in SERVED_BY_RUST {
        // Neither backend has the route when downloads are off, so every method goes to PHP's 404.
        let download = matches!(path, "/api/songs/{song}/download-url" | "/download/songs");
        if download && !config.section::<Koel>().allow_download {
            continue;
        }
        let others: Vec<Method> = METHODS.into_iter().filter(|method| !served.contains(method)).collect();
        route.on(&others, path, proxy).middleware(limits());
    }

    // PHP's fallback route, for the paths no route of either backend serves; the rest go to PHP.
    let fallback = route
        .fallback(app_shell::fallback)
        .middleware(limits())
        .middleware(php_unless_fallback)
        .middleware(add_request_context);
    if config.section::<Koel>().demo {
        // The demo index reads the account the new session flashed, from Rust's own session.
        fallback.middleware(EncryptCookies::default()).middleware(StartSession);
    }
}

/// The web routes PHP still serves (routes/web.base.php and the packages' routes) that a `GET`
/// no Rust route matched may be for, so they reach PHP before the fallback: exact paths, then
/// path prefixes.
const PHP_WEB_PATHS: &[&str] = &["/broadcasting/auth", "/sanctum/csrf-cookie", "/log-viewer"];
// PHP's storage link may point somewhere other than Rust's public directory.
const PHP_WEB_PREFIXES: &[&str] = &["/radio/stream/", "/log-viewer/", "/storage/"];

/// Sends a request to PHP unless PHP would answer it with its fallback route (routes/web.base.php):
/// a `GET` or `HEAD` that no route of PHP's matches and no file of `public` (which PHP's server and
/// a deployment's web server serve first) is at. API paths always go to PHP, which still serves
/// most of them, and so do Subsonic paths without clean URLs, since PHP answers their `404` as a
/// Subsonic error. A path PHP would read differently from the router here (encoded or doubled
/// slashes, dot segments, a trailing slash, which PHP's router trims) goes to PHP too, which
/// answers it as before.
#[middleware]
pub async fn php_unless_fallback(request: Request, next: Next) -> Response {
    if reaches_php_fallback(&request) {
        next.run(request).await
    } else {
        proxy(request.into_http()).await
    }
}

fn reaches_php_fallback(request: &Request) -> bool {
    let path = request.path();

    matches!(*request.method(), Method::GET | Method::HEAD)
        && !path.contains(['%', '+'])
        && !path.contains("//")
        && !path.contains("/.")
        && !(path.len() > 1 && path.ends_with('/'))
        && !path.starts_with("/api/")
        && (laravel::config().section::<Koel>().clean_urls_enabled || !path.starts_with("/rest/"))
        && !PHP_WEB_PATHS.contains(&path)
        && !PHP_WEB_PREFIXES.iter().any(|prefix| path.starts_with(prefix))
        && !crate::helpers::public_path()
            .join(path.trim_start_matches('/'))
            .exists()
}

/// PHP enforces its own body, upload and time limits; a stream may run for as long as the song...
pub(crate) fn limits() -> (LimitBody, LimitUploads, Timeout) {
    (LimitBody::none(), LimitUploads::none(), Timeout::none())
}

#[middleware]
pub async fn remember_method(mut request: Request, next: Next) -> Response {
    let method = request.method().clone();
    request.extensions_mut().insert(ClientMethod(method));

    next.run(request).await
}

/// Sends a request to PHP when the segment after `/api/songs/` isn't a UUID. PHP's song routes
/// match only `Uuid::REGEX` (lowercase), so PHP answers such a request with its route-not-found
/// `404`, before authentication; put this outside a song route's `Authenticate`.
#[middleware]
pub async fn php_unless_song_uuid(request: Request, next: Next) -> Response {
    let song = request
        .path()
        .strip_prefix("/api/songs/")
        .and_then(|rest| rest.split('/').next())
        .unwrap_or_default();

    if is_lowercase_uuid(song) {
        next.run(request).await
    } else {
        proxy(request.into_http()).await
    }
}

/// Sends a request to PHP when the segment after `/api/podcasts/` isn't a UUID: PHP's
/// `podcasts/{podcast}/rating` route matches only `Uuid::REGEX` (lowercase), so PHP answers such a
/// request with its route-not-found `404`, before authentication. The other podcast routes match
/// any id and stay here.
#[middleware]
pub async fn php_unless_podcast_uuid(request: Request, next: Next) -> Response {
    let podcast = request
        .path()
        .strip_prefix("/api/podcasts/")
        .and_then(|rest| rest.split('/').next())
        .unwrap_or_default();

    if is_lowercase_uuid(podcast) {
        next.run(request).await
    } else {
        proxy(request.into_http()).await
    }
}

/// Sends a request to PHP when its path has an encoded slash (`%2F`). PHP matches routes against
/// the decoded path, so such a segment fills no route parameter there and PHP answers its
/// route-not-found `404`; Rust's router would match it as one segment.
#[middleware]
pub async fn php_if_encoded_slash(request: Request, next: Next) -> Response {
    if request.path().to_ascii_lowercase().contains("%2f") {
        proxy(request.into_http()).await
    } else {
        next.run(request).await
    }
}

/// Matches PHP's `Uuid::REGEX`: `8-4-4-4-12` lowercase hex digits.
fn is_lowercase_uuid(value: &str) -> bool {
    let groups: Vec<&str> = value.split('-').collect();

    groups.iter().map(|group| group.len()).eq([8, 4, 4, 4, 12])
        && groups
            .iter()
            .all(|group| group.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')))
}

// The raw request, not `Request`, whose extractor would read the body into memory first...
pub(crate) async fn proxy(request: axum::extract::Request) -> Response {
    forward(Request::from_http(request)).await
}

/// Sends the request to PHP and hands back its response, for a route Rust serves only some of the
/// time, such as a Plus route while Rust can't tell the edition. A body a handler read goes as the
/// client sent it.
pub async fn forward(request: Request) -> Response {
    let legacy = laravel::config().section::<Koel>().legacy_url.clone();
    let target = format!(
        "{}{}",
        legacy.trim_end_matches('/'),
        request.uri().path_and_query().map_or("/", |path| path.as_str())
    );
    let method = request.extension::<ClientMethod>().map(|method| method.0.clone());
    let peer = request
        .extension::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip().to_canonical());
    let secure = request.is_secure();

    let (mut parts, body) = request.into_http().into_parts();
    let version = parts.version;
    let Ok(uri) = target.parse() else {
        return Response::new(StatusCode::BAD_GATEWAY);
    };
    parts.uri = uri;
    if let Some(method) = method {
        parts.method = method;
    }
    strip_hop_by_hop(&mut parts.headers);
    forwarded_headers(&mut parts.headers, peer, secure);

    match CLIENT.request(http_request(parts, body)).await {
        Ok(response) => {
            let (mut parts, body) = response.into_parts();
            // PHP's server ends a body without a length by closing the connection. Answering
            // that as HTTP/1.0 does the same, where HTTP/1.1 would add `Transfer-Encoding`...
            let close_delimited = !parts.headers.contains_key(header::CONTENT_LENGTH)
                && !parts.headers.contains_key(header::TRANSFER_ENCODING);
            if close_delimited && version == Version::HTTP_11 {
                parts.version = Version::HTTP_10;
            } else {
                parts.version = version;
            }
            strip_hop_by_hop(&mut parts.headers);
            parts.extensions.clear();
            parts.extensions.insert(Proxied(parts.headers.clone()));
            Response::from_http(axum::http::Response::from_parts(parts, Body::new(body)))
        }
        Err(error) => {
            tracing::error!(%error, target, "the PHP app didn't answer a proxied request");
            Response::new(StatusCode::BAD_GATEWAY)
        }
    }
}

fn http_request(parts: axum::http::request::Parts, body: Body) -> axum::http::Request<Body> {
    let mut request = axum::http::Request::from_parts(parts, body);
    // Laravel Rust's extensions mean nothing to PHP...
    request.extensions_mut().clear();
    request
}

fn strip_hop_by_hop(headers: &mut header::HeaderMap) {
    let named: Vec<String> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|name| name.trim().to_ascii_lowercase())
        .filter(|name| !name.is_empty())
        .collect();

    for name in HOP_BY_HOP.iter().copied().chain(named.iter().map(String::as_str)) {
        headers.remove(name);
    }
}

/// Appends the client to `X-Forwarded-For` and fills in the host, port and scheme it asked for,
/// keeping those a trusted proxy in front already set (the kernel drops untrusted ones).
fn forwarded_headers(headers: &mut header::HeaderMap, peer: Option<std::net::IpAddr>, secure: bool) {
    if let Some(peer) = peer {
        let chain = match headers.get("x-forwarded-for").and_then(|value| value.to_str().ok()) {
            Some(chain) if !chain.trim().is_empty() => format!("{chain}, {peer}"),
            _ => peer.to_string(),
        };
        insert(headers, "x-forwarded-for", &chain);
    }

    let proto = match headers.get("x-forwarded-proto").and_then(|value| value.to_str().ok()) {
        Some(proto) => proto.to_owned(),
        None => {
            let proto = if secure { "https" } else { "http" };
            insert(headers, "x-forwarded-proto", proto);
            proto.to_owned()
        }
    };

    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let Some(host) = host else { return };
    if !headers.contains_key("x-forwarded-host") {
        insert(headers, "x-forwarded-host", &host);
    }
    if !headers.contains_key("x-forwarded-port") {
        let port = host
            .rsplit_once(':')
            .map(|(_, port)| port)
            .filter(|port| !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit()))
            .unwrap_or(if proto.eq_ignore_ascii_case("https") {
                "443"
            } else {
                "80"
            })
            .to_owned();
        insert(headers, "x-forwarded-port", &port);
    }
}

fn insert(headers: &mut header::HeaderMap, name: &'static str, value: &str) {
    if let Ok(value) = value.parse() {
        headers.insert(name, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> header::HeaderMap {
        let mut headers = header::HeaderMap::new();
        for (name, value) in pairs {
            headers.append(*name, value.parse().unwrap());
        }
        headers
    }

    #[test]
    fn forwarded_headers_describe_the_clients_request() {
        let peer = Some("10.1.2.3".parse().unwrap());

        let mut plain = headers(&[("host", "koel.test:8200")]);
        forwarded_headers(&mut plain, peer, false);
        assert_eq!(plain["x-forwarded-for"], "10.1.2.3");
        assert_eq!(plain["x-forwarded-proto"], "http");
        assert_eq!(plain["x-forwarded-host"], "koel.test:8200");
        assert_eq!(plain["x-forwarded-port"], "8200");

        // A trusted proxy in front already described the request...
        let mut behind = headers(&[
            ("host", "127.0.0.1:8200"),
            ("x-forwarded-for", "203.0.113.9"),
            ("x-forwarded-proto", "https"),
            ("x-forwarded-host", "koel.example.com"),
        ]);
        forwarded_headers(&mut behind, peer, false);
        assert_eq!(behind["x-forwarded-for"], "203.0.113.9, 10.1.2.3");
        assert_eq!(behind["x-forwarded-proto"], "https");
        assert_eq!(behind["x-forwarded-host"], "koel.example.com");
        assert_eq!(behind["x-forwarded-port"], "443");
    }

    #[test]
    fn hop_by_hop_headers_stay_behind() {
        let mut map = headers(&[
            ("connection", "close, x-trace"),
            ("x-trace", "1"),
            ("transfer-encoding", "chunked"),
            ("content-length", "3"),
            ("host", "koel.test"),
        ]);
        strip_hop_by_hop(&mut map);
        let mut names: Vec<&str> = map.keys().map(header::HeaderName::as_str).collect();
        names.sort_unstable();
        assert_eq!(names, ["content-length", "host"]);
    }
}
