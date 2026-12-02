//! `AudioUrlSigner` (app/Services/Streamer/AudioUrlSigner.php) and the signature checks of the
//! routes that take its URLs: `audio.auth`'s `hasValidRelativeSignatureWhileIgnoring(['time'])`
//! on `song.play`, `radio.stream` and `songs.download`, and the `signed` middleware's
//! `hasValidSignature()` on `embeds.stream`.
//!
//! The URLs are Laravel PHP's, byte for byte, so either backend accepts what the other signed:
//! `URL::temporarySignedRoute` sorts the parameters by name, adds `expires`, builds the route's
//! URL (path parameters through `RouteUrlGenerator`'s encoding, the rest through
//! `http_build_query(.., PHP_QUERY_RFC3986)`), and appends the HMAC-SHA256, in hex, of that URL
//! under the raw `APP_KEY` string, `base64:` prefix included. Laravel Rust's
//! `url::temporary_signed_route` signs routes it serves, and these routes still live in PHP, so
//! this module builds them itself. `tests/it/signed_urls.rs` checks it against URLs PHP signed.

use std::fmt::Write as _;

use hmac::{Hmac, KeyInit, Mac};
use laravel::http::Request;
use sha2::Sha256;

use crate::helpers::static_url;
use crate::models::{RadioStation, Song, User};

/// How long a URL stays valid after the song would have finished playing.
const EXTRA_VALID_SECONDS: i64 = 30 * 60;

/// How long an embed's stream URL stays valid.
const EMBED_VALID_SECONDS: i64 = 24 * 60 * 60;

/// The route URIs of routes/web.base.php these URLs point to.
pub mod routes {
    pub const SONG_PLAY: &str = "play/{songId}/{transcode?}/{bitRate?}";
    pub const RADIO_STREAM: &str = "radio/stream/{radioStation}";
    pub const SONGS_DOWNLOAD: &str = "download/songs";
    pub const EMBEDS_STREAM: &str = "embeds/{embed}/stream/{song}/{options}";
}

/// A route parameter: a value, a list that the query string writes as `name[0]=..&name[1]=..`,
/// or an array with its own keys, written as `name[key]=..`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Param {
    Value(String),
    List(Vec<String>),
    Map(Vec<(String, String)>),
}

impl From<&str> for Param {
    fn from(value: &str) -> Self {
        Self::Value(value.to_owned())
    }
}

impl From<String> for Param {
    fn from(value: String) -> Self {
        Self::Value(value)
    }
}

/// The keys and URL root that sign and check URLs, read once so that signing never waits.
#[derive(Debug, Clone)]
pub struct UrlSigner {
    /// `APP_KEY`, which signs, then `APP_PREVIOUS_KEYS`, which only check.
    keys: Vec<String>,
    /// The absolute URL root, as PHP's `url()` builds it: the request's (or `APP_URL`), with
    /// `FORCE_HTTPS` applied.
    root: String,
}

impl UrlSigner {
    /// The application's keys and URL root.
    pub fn current() -> Self {
        let config = laravel::config();
        let keys = std::iter::once(config.app.key.clone().unwrap_or_default())
            .chain(config.app.previous_keys.iter().cloned())
            .collect();

        Self::new(keys, crate::http::url("/"))
    }

    /// A signer with these keys (the first signs) and URL root.
    pub fn new(keys: Vec<String>, root: impl Into<String>) -> Self {
        let root = root.into();

        Self {
            keys,
            root: root.trim_end_matches('/').to_owned(),
        }
    }

    /// `URL::temporarySignedRoute($route, $expires, $parameters, $absolute)`: the route's URL with
    /// `expires` (Unix seconds) and the `signature` over the URL, absolute or only the path and
    /// query.
    pub fn temporary_signed_route(
        &self,
        route: &str,
        parameters: &[(&str, Param)],
        expires: i64,
        absolute: bool,
    ) -> String {
        let mut parameters = parameters.to_vec();
        if !parameters.iter().any(|(name, _)| *name == "expires") {
            parameters.push(("expires", Param::Value(expires.to_string())));
        }
        // ksort()...
        parameters.sort_by_key(|(name, _)| *name);

        let url = route_url(&self.root, route, parameters, absolute);
        let signature = hmac_hex(self.keys.first().map_or("", String::as_str), &url);
        let separator = if url.contains('?') { '&' } else { '?' };

        format!("{url}{separator}signature={signature}")
    }

    /// `signSongPlayUrl`: the relative `song.play` URL under [`static_url`] (the CDN when one is
    /// set), valid while the song plays and half an hour more. `transcode` wins over the
    /// natively playable lossless formats the client named (`flac`, `alac`, `wav`, `aiff`), each
    /// with the array key the client gave it (`lossless[]=flac` is key `0`), which PHP keeps.
    pub fn song_play_url(
        &self,
        song_id: &str,
        length: f64,
        user_public_id: Option<&str>,
        transcode: bool,
        lossless: &[(&str, &str)],
        now: i64,
    ) -> String {
        let mut parameters = vec![("songId", Param::from(song_id))];
        parameters.extend(user_public_id.map(|user| ("user", Param::from(user))));

        if transcode {
            parameters.push(("transcode", Param::from("1")));
        } else if !lossless.is_empty() {
            let formats = lossless
                .iter()
                .map(|(key, format)| ((*key).to_owned(), (*format).to_owned()))
                .collect();
            parameters.push(("lossless", Param::Map(formats)));
        }

        // (int) ceil($song->length)...
        let playback = length.ceil() as i64;
        let path = self.temporary_signed_route(
            routes::SONG_PLAY,
            &parameters,
            now + playback + EXTRA_VALID_SECONDS,
            false,
        );

        static_url(Some(&path))
    }

    /// `signRadioStreamUrl`: the relative `radio.stream` URL under [`static_url`], valid for half
    /// an hour.
    pub fn radio_stream_url(&self, station_id: &str, user_public_id: Option<&str>, now: i64) -> String {
        let mut parameters = vec![("radioStation", Param::from(station_id))];
        parameters.extend(user_public_id.map(|user| ("user", Param::from(user))));
        let path = self.temporary_signed_route(routes::RADIO_STREAM, &parameters, now + EXTRA_VALID_SECONDS, false);

        static_url(Some(&path))
    }

    /// `signSongDownloadUrl`: the relative `songs.download` URL under the app's own root (never
    /// the CDN), valid for half an hour.
    pub fn song_download_url(&self, song_id: &str, user_public_id: Option<&str>, now: i64) -> String {
        let mut parameters = vec![("songs", Param::List(vec![song_id.to_owned()]))];
        parameters.extend(user_public_id.map(|user| ("user", Param::from(user))));
        let path = self.temporary_signed_route(routes::SONGS_DOWNLOAD, &parameters, now + EXTRA_VALID_SECONDS, false);

        format!("{}{path}", self.root)
    }

    /// SongResource's `embed_stream_url`: the absolute `embeds.stream` URL of a song in an embed
    /// with these (encrypted) options, valid for a day.
    pub fn embed_stream_url(&self, embed_id: &str, song_id: &str, options: &str, now: i64) -> String {
        let parameters = [
            ("song", Param::from(song_id)),
            ("embed", Param::from(embed_id)),
            ("options", Param::from(options)),
        ];

        self.temporary_signed_route(routes::EMBEDS_STREAM, &parameters, now + EMBED_VALID_SECONDS, true)
    }

    /// `hasCorrectSignature() && signatureHasNotExpired()` for a URL: `payload_url` is the URL
    /// without its query (`'/'.$request->path()` for a relative check), `query` the raw query
    /// string, and `ignore` the parameters that may be added or changed.
    pub fn check(&self, payload_url: &str, query: Option<&str>, ignore: &[&str], now: i64) -> bool {
        let Some(QueryValue::Text(signature)) = query_value(query, "signature") else {
            return false;
        };

        let signed = query
            .unwrap_or_default()
            .split('&')
            .filter(|part| {
                let name = part.split('=').next().unwrap_or_default();
                name != "signature" && !ignore.contains(&name)
            })
            .collect::<Vec<_>>()
            .join("&");
        let original = format!("{payload_url}?{signed}");
        let original = original.trim_end_matches('?');

        let correct = self
            .keys
            .iter()
            .any(|key| constant_time_eq(hmac_hex(key, original).as_bytes(), signature.as_bytes()));

        correct && not_expired(query_value(query, "expires"), now)
    }

    /// [`check`](Self::check) for a whole URL as a client would send it: relative (only its path
    /// and query are signed, as `audio.auth` checks) or absolute (as the `signed` middleware
    /// checks).
    pub fn check_url(&self, url: &str, absolute: bool, ignore: &[&str], now: i64) -> bool {
        let (origin, path, query) = split_url(url);
        let payload = if absolute {
            format!("{}{path}", scheme_and_http_host(origin))
                .trim_end_matches('/')
                .to_owned()
        } else {
            relative_payload(path)
        };

        self.check(&payload, query, ignore, now)
    }
}

/// [`UrlSigner::song_play_url`] for a song and the user who plays it.
pub fn sign_song_play_url(song: &Song, user: &User, transcode: bool, lossless: &[(&str, &str)]) -> String {
    UrlSigner::current().song_play_url(
        song.id.as_str(),
        song.length,
        user.public_id.as_deref(),
        transcode,
        lossless,
        now(),
    )
}

/// [`UrlSigner::radio_stream_url`] for a station and the user who listens.
pub fn sign_radio_stream_url(station: &RadioStation, user: &User) -> String {
    UrlSigner::current().radio_stream_url(station.id.as_str(), user.public_id.as_deref(), now())
}

/// [`UrlSigner::song_download_url`] for a song and the user who downloads it.
pub fn sign_song_download_url(song: &Song, user: &User) -> String {
    UrlSigner::current().song_download_url(song.id.as_str(), user.public_id.as_deref(), now())
}

/// The `embeds.stream` signer for an embed payload, for `ResourceContext::embedding`: it reads
/// the keys, URL root and time now, so each song's URL is signed without waiting.
pub fn embed_stream_signer(embed_id: &str, options: &str) -> impl Fn(&Song) -> String + Send + Sync + 'static {
    let signer = UrlSigner::current();
    let (embed_id, options, now) = (embed_id.to_owned(), options.to_owned(), now());

    move |song| signer.embed_stream_url(&embed_id, song.id.as_str(), &options, now)
}

/// `$request->hasValidRelativeSignatureWhileIgnoring($ignore)`, which `audio.auth` calls with
/// `['time']`.
pub fn has_valid_relative_signature_while_ignoring(request: &Request, ignore: &[&str]) -> bool {
    let uri = request.uri();

    UrlSigner::current().check(&relative_payload(uri.path()), uri.query(), ignore, now())
}

/// `$request->hasValidSignature()`, the `signed` middleware's check on `embeds.stream`.
pub fn has_valid_signature(request: &Request) -> bool {
    let uri = request.uri();
    let payload = format!("{}{}", scheme_and_http_host(&request.origin()), uri.path());

    UrlSigner::current().check(payload.trim_end_matches('/'), uri.query(), &[], now())
}

/// Symfony's `getSchemeAndHttpHost()` for an origin: the host in lowercase, without the scheme's
/// default port.
fn scheme_and_http_host(origin: &str) -> String {
    let origin = origin.to_ascii_lowercase();
    let default_port = if origin.starts_with("https://") { ":443" } else { ":80" };

    origin.strip_suffix(default_port).map_or(origin.clone(), str::to_owned)
}

fn now() -> i64 {
    laravel::now().timestamp().as_second()
}

/// `'/'.$request->path()`, where `path()` is the raw path without its outer slashes, or `/`.
fn relative_payload(path: &str) -> String {
    match path.trim_matches('/') {
        "" => "//".to_owned(),
        path => format!("/{path}"),
    }
}

/// A URL's origin (`scheme://host[:port]`), path and query, as sent: nothing is decoded.
fn split_url(url: &str) -> (&str, &str, Option<&str>) {
    let (url, query) = url
        .split_once('?')
        .map_or((url, None), |(url, query)| (url, Some(query)));
    let authority_start = url.find("://").map_or(0, |at| at + 3);
    let path_start = url[authority_start..]
        .find('/')
        .map_or(url.len(), |at| authority_start + at);

    (&url[..path_start], &url[path_start..], query)
}

/// `RouteUrlGenerator::to()` for a route of named parameters: the parameters the URI names fill
/// it, the others make the query string, and the whole URL is encoded the way Laravel encodes it.
fn route_url(root: &str, route: &str, mut parameters: Vec<(&str, Param)>, absolute: bool) -> String {
    let mut path = String::new();
    let mut rest = route;

    while let Some(open) = rest.find('{') {
        let close = open + rest[open..].find('}').expect("route parameters close");
        path.push_str(&rest[..open]);
        let name = rest[open + 1..close].trim_end_matches('?');

        let filled = parameters
            .iter()
            .position(|(key, value)| *key == name && !matches!(value, Param::Value(value) if value.is_empty()));
        if let Some(index) = filled {
            if let (_, Param::Value(value)) = parameters.remove(index) {
                path.push_str(&encode_parameter(&value));
            }
        } else {
            // An optional parameter left out, or an empty one, which PHP drops...
            parameters.retain(|(key, _)| *key != name);
        }
        rest = &rest[close + 1..];
    }
    path.push_str(rest);

    // UrlGenerator::format()...
    let mut uri = format!("{root}/{}", path.trim_matches('/'))
        .trim_matches('/')
        .to_owned();
    let query = build_query(&parameters);
    if !query.is_empty() {
        let _ = write!(uri, "?{query}");
    }

    let uri = encode_uri(&uri);
    if absolute {
        return uri;
    }

    // preg_replace('#^(//|[^/?])+#', '', $uri)...
    let mut relative = uri.as_str();
    loop {
        if let Some(stripped) = relative.strip_prefix("//") {
            relative = stripped;
        } else if relative.starts_with(|c| c != '/' && c != '?') {
            relative = &relative[relative.chars().next().map_or(0, char::len_utf8)..];
        } else {
            break;
        }
    }

    format!("/{}", relative.trim_start_matches('/'))
}

/// `RouteUrlGenerator::encodeParameter()` for a string.
fn encode_parameter(value: &str) -> String {
    value.replace('%', "%25").replace('?', "%3F").replace('#', "%23")
}

/// `http_build_query($parameters, '', '&', PHP_QUERY_RFC3986)`.
fn build_query(parameters: &[(&str, Param)]) -> String {
    let mut pairs = Vec::new();

    for (name, value) in parameters {
        match value {
            Param::Value(value) => pairs.push(format!("{}={}", rawurlencode(name), rawurlencode(value))),
            Param::List(values) => {
                for (index, value) in values.iter().enumerate() {
                    pairs.push(format!(
                        "{}={}",
                        rawurlencode(&format!("{name}[{index}]")),
                        rawurlencode(value)
                    ));
                }
            }
            Param::Map(entries) => {
                for (key, value) in entries {
                    pairs.push(format!(
                        "{}={}",
                        rawurlencode(&format!("{name}[{key}]")),
                        rawurlencode(value)
                    ));
                }
            }
        }
    }

    pairs.join("&")
}

/// `strtr(rawurlencode($uri), $this->dontEncode)`: RouteUrlGenerator encodes the whole URL, then
/// puts back the characters URLs may hold.
fn encode_uri(uri: &str) -> String {
    const DONT_ENCODE: [(&str, char); 14] = [
        ("%2F", '/'),
        ("%40", '@'),
        ("%3A", ':'),
        ("%3B", ';'),
        ("%2C", ','),
        ("%3D", '='),
        ("%2B", '+'),
        ("%21", '!'),
        ("%2A", '*'),
        ("%7C", '|'),
        ("%3F", '?'),
        ("%26", '&'),
        ("%23", '#'),
        ("%25", '%'),
    ];

    let encoded = rawurlencode(uri);
    let mut uri = String::with_capacity(encoded.len());
    let mut rest = encoded.as_str();

    while !rest.is_empty() {
        match DONT_ENCODE.iter().find(|(code, _)| rest.starts_with(code)) {
            Some((code, character)) => {
                uri.push(*character);
                rest = &rest[code.len()..];
            }
            None => {
                let character = rest.chars().next().expect("not empty");
                uri.push(character);
                rest = &rest[character.len_utf8()..];
            }
        }
    }

    uri
}

/// PHP's `rawurlencode()`: every byte but letters, digits and `-_.~` as `%XX`.
fn rawurlencode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }

    encoded
}

fn hmac_hex(key: &str, message: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("HMAC takes keys of any length");
    mac.update(message.as_bytes());

    mac.finalize()
        .into_bytes()
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// `hash_equals()`.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |difference, (a, b)| difference | (a ^ b)) == 0
}

/// A query parameter as `$request->query()` reads it: text, or something else (an array).
enum QueryValue {
    Text(String),
    Other,
}

/// `$request->query($name)`: PHP keeps the last of repeated keys, reads `.` and spaces in a key's
/// name as `_`, and makes `name[..]` an array.
fn query_value(query: Option<&str>, name: &str) -> Option<QueryValue> {
    url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .filter_map(|(key, value)| {
            let (base, array) = match key.find('[') {
                Some(at) if key[at..].contains(']') => (&key[..at], true),
                _ => (&key[..], false),
            };
            (base.replace(['.', ' '], "_") == name).then(|| {
                if array {
                    QueryValue::Other
                } else {
                    QueryValue::Text(value.into_owned())
                }
            })
        })
        .last()
}

/// `signatureHasNotExpired()`: `! ($expires && now()->getTimestamp() > $expires)`, with PHP's
/// comparison of an integer and a string.
fn not_expired(expires: Option<QueryValue>, now: i64) -> bool {
    match expires {
        None => true,
        Some(QueryValue::Other) => false,
        Some(QueryValue::Text(expires)) if expires.is_empty() || expires == "0" => true,
        Some(QueryValue::Text(expires)) => match php_numeric(&expires) {
            Some(expires) => (now as f64) <= expires,
            // A non-numeric string compares with the integer as strings...
            None => now.to_string().as_str() <= expires.as_str(),
        },
    }
}

/// The number a PHP numeric string holds, such as `" 12"`, `"1.5e3"` or `"12 "`.
fn php_numeric(value: &str) -> Option<f64> {
    let trimmed = value.trim_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
    let numeric = !trimmed.is_empty()
        && trimmed.bytes().any(|byte| byte.is_ascii_digit())
        && trimmed
            .bytes()
            .all(|byte| byte.is_ascii_digit() || b"+-.eE".contains(&byte));

    numeric.then(|| trimmed.parse().ok()).flatten()
}
