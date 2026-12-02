//! Port of `app/Http/Integrations/Lastfm`: the connector, its authenticator, and its six requests.
//!
//! Every request carries `api_key`: in the query of a GET, in the form body of a POST. Requests
//! that need a signature (`RequiresSignature`) also carry `api_sig`, the MD5 of their parameters
//! sorted by name and concatenated as `namevalue` without `format`, followed by the secret. Queries
//! and form bodies are encoded as PHP's `http_build_query` encodes them, in the same order, so a
//! request is byte for byte the one PHP sends.

use laravel::http::Method;
use laravel::http::client::{self, Response};
use md5::{Digest, Md5};
use serde_json::Value;

use super::Connector;
use crate::config::integrations::Lastfm;
use crate::helpers::{html_entity_decode, php};
use crate::values::{AlbumInformation, ArtistInformation, Text, Track};

/// One Last.fm API call: its HTTP method, its parameters in PHP's order, and whether it's signed.
#[derive(Clone, Debug, PartialEq)]
pub struct LastfmRequest {
    pub method: Method,
    pub parameters: Vec<(&'static str, String)>,
    pub signed: bool,
}

impl LastfmRequest {
    fn get(parameters: Vec<(&'static str, String)>) -> Self {
        Self {
            method: Method::GET,
            parameters,
            signed: false,
        }
    }

    fn post(parameters: Vec<(&'static str, String)>) -> Self {
        Self {
            method: Method::POST,
            parameters,
            signed: true,
        }
    }

    /// `GetArtistInfoRequest`.
    pub fn artist_info(artist: &str) -> Self {
        Self::get(vec![
            ("method", "artist.getInfo".into()),
            ("artist", artist.into()),
            ("autocorrect", "1".into()),
            ("format", "json".into()),
        ])
    }

    /// `GetAlbumInfoRequest`.
    pub fn album_info(album: &str, artist: &str) -> Self {
        Self::get(vec![
            ("method", "album.getInfo".into()),
            ("artist", artist.into()),
            ("album", album.into()),
            ("autocorrect", "1".into()),
            ("format", "json".into()),
        ])
    }

    /// `GetSessionKeyRequest`: a signed GET.
    pub fn session_key(token: &str) -> Self {
        Self {
            signed: true,
            ..Self::get(vec![
                ("method", "auth.getSession".into()),
                ("token", token.into()),
                ("format", "json".into()),
            ])
        }
    }

    /// `ScrobbleRequest`. `album` is `None` for the unknown album, which Last.fm doesn't get.
    pub fn scrobble(artist: &str, track: &str, timestamp: i64, session_key: &str, album: Option<&str>) -> Self {
        let mut parameters = vec![
            ("method", "track.scrobble".into()),
            ("artist", artist.into()),
            ("track", track.into()),
            ("timestamp", timestamp.to_string()),
            ("sk", session_key.into()),
        ];
        parameters.extend(album.map(|album| ("album", album.to_owned())));

        Self::post(parameters)
    }

    /// `ToggleLoveTrackRequest`.
    pub fn toggle_love(love: bool, session_key: &str, artist: &str, track: &str) -> Self {
        Self::post(vec![
            ("method", if love { "track.love" } else { "track.unlove" }.into()),
            ("sk", session_key.into()),
            ("artist", artist.into()),
            ("track", track.into()),
        ])
    }

    /// `UpdateNowPlayingRequest`. `album` is `None` for the unknown album.
    pub fn update_now_playing(
        artist: &str,
        track: &str,
        duration: f64,
        session_key: &str,
        album: Option<&str>,
    ) -> Self {
        let mut parameters = vec![
            ("method", "track.updateNowPlaying".into()),
            ("artist", artist.into()),
            ("track", track.into()),
            ("duration", php::float_to_string(duration)),
            ("sk", session_key.into()),
        ];
        parameters.extend(album.map(|album| ("album", album.to_owned())));

        Self::post(parameters)
    }
}

/// `LastfmConnector` with `LastfmAuthenticator`.
#[derive(Clone, Debug)]
pub struct LastfmConnector {
    connector: Connector,
    key: String,
    secret: String,
}

impl Default for LastfmConnector {
    fn default() -> Self {
        Self::new()
    }
}

impl LastfmConnector {
    /// With `LASTFM_API_KEY` and `LASTFM_API_SECRET`.
    pub fn new() -> Self {
        let config = laravel::config();
        let config = config.section::<Lastfm>();

        Self {
            connector: Connector::lastfm(),
            key: config.key.clone().unwrap_or_default(),
            secret: config.secret.clone().unwrap_or_default(),
        }
    }

    /// The parameters sent: the request's, then `api_key`, then `api_sig` when it's signed.
    pub fn parameters(&self, request: &LastfmRequest) -> Vec<(&'static str, String)> {
        let mut parameters = request.parameters.clone();
        parameters.push(("api_key", self.key.clone()));

        if request.signed {
            let signature = signature(&parameters, &self.secret);
            parameters.push(("api_sig", signature));
        }

        parameters
    }

    /// Sends the request. Like Saloon's default, any status is `Ok`.
    ///
    /// # Errors
    ///
    /// Fails when no response arrives.
    pub async fn send(&self, request: &LastfmRequest) -> Result<Response, client::Error> {
        let parameters = self.parameters(request);
        let pending = if request.method == Method::GET {
            self.connector.get(&format!("/?{}", http_build_query(&parameters)))
        } else {
            self.connector
                .request(request.method.clone(), "/")
                .body(http_build_query(&parameters), "application/x-www-form-urlencoded")
        };

        self.connector.send(pending).await
    }
}

/// `LastfmAuthenticator::createSignature()`.
pub fn signature(parameters: &[(&str, String)], secret: &str) -> String {
    let mut sorted: Vec<_> = parameters.iter().filter(|(name, _)| *name != "format").collect();
    sorted.sort_by_key(|(name, _)| *name);

    let mut text: String = sorted.iter().map(|(name, value)| format!("{name}{value}")).collect();
    text.push_str(secret);

    Md5::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// PHP's `http_build_query()`, as Guzzle encodes a form body.
fn http_build_query(parameters: &[(&str, String)]) -> String {
    parameters
        .iter()
        .map(|(name, value)| format!("{}={}", php::urlencode(name), php::urlencode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// `FormatsLastFmText::formatLastFmText()`: decodes entities, drops tags, turns line breaks into
/// `<br />`, and removes Last.fm's "Read more" and licence lines.
pub fn format_lastfm_text(value: Option<&str>) -> String {
    const ARTIFACTS: [&str; 3] = [
        "Read more on Last.fm.",
        "Read more on Last.fm",
        "User-contributed text is available under the Creative Commons By-SA License; additional terms may apply.",
    ];

    let Some(value) = value.filter(|value| php::truthy(value)) else {
        return String::new();
    };

    let mut text = nl2br(&php::strip_tags(&html_entity_decode(value)));
    for artifact in ARTIFACTS {
        text = text.replace(artifact, "");
    }

    php::trim(&text).to_owned()
}

/// PHP's `nl2br()`: `<br />` before each `\r\n`, `\n\r`, `\n` and `\r`.
fn nl2br(value: &str) -> String {
    let mut result = String::with_capacity(value.len());
    let mut characters = value.chars().peekable();

    while let Some(character) = characters.next() {
        if matches!(character, '\r' | '\n') {
            result.push_str("<br />");
            result.push(character);

            if let Some(&next) = characters.peek()
                && matches!(next, '\r' | '\n')
                && next != character
            {
                result.push(next);
                characters.next();
            }
        } else {
            result.push(character);
        }
    }

    result
}

/// `GetArtistInfoRequest::createDtoFromResponse()`: `None` without an `artist` object, such as
/// Last.fm's "not found" error.
///
/// # Errors
///
/// Fails when the body isn't JSON.
pub fn artist_information(response: &Response) -> Result<Option<ArtistInformation>, client::Error> {
    let body: Value = response.json()?;
    let artist = &body["artist"];

    if !php::truthy_value(artist) {
        return Ok(None);
    }

    Ok(Some(ArtistInformation::make(
        artist["url"].as_str().map(str::to_owned),
        None,
        Text::new(
            format_lastfm_text(artist["bio"]["summary"].as_str()),
            format_lastfm_text(artist["bio"]["content"].as_str()),
        ),
    )))
}

/// `GetAlbumInfoRequest::createDtoFromResponse()`: `None` without an `album` object. A single
/// track comes as an object instead of a list.
///
/// The cover stays `None`, as in PHP, whose `Arr::get($images, '0.#text')` can't read into the
/// decoded image objects.
///
/// # Errors
///
/// Fails when the body isn't JSON.
pub fn album_information(response: &Response) -> Result<Option<AlbumInformation>, client::Error> {
    let body: Value = response.json()?;
    let album = &body["album"];

    if !php::truthy_value(album) {
        return Ok(None);
    }

    let tracks = match &album["tracks"]["track"] {
        Value::Array(tracks) => tracks.iter().collect(),
        Value::Null => Vec::new(),
        track => vec![track],
    };

    Ok(Some(AlbumInformation::make(
        album["url"].as_str().map(str::to_owned),
        None,
        Text::new(
            format_lastfm_text(album["wiki"]["summary"].as_str()),
            format_lastfm_text(album["wiki"]["content"].as_str()),
        ),
        tracks
            .into_iter()
            .map(|track| Track {
                title: track["name"].as_str().map(str::to_owned),
                length: php::int(&track["duration"]).into(),
                url: track["url"].as_str().map(str::to_owned),
            })
            .collect(),
    )))
}
