//! The Subsonic and OpenSubsonic API (routes/subsonic.php): `/rest/{endpoint}` and
//! `/rest/{endpoint}.view` on GET and POST, behind the `api` group's request context and build
//! header, without CORS.
//!
//! Rust takes the API over one endpoint at a time. Every request is read and authenticated here,
//! as PHP's `NormalizeSubsonicArrayParams` and `AuthenticateSubsonicRequests` do for every
//! endpoint; [`serve`] lists every endpoint koel routes, and a multipart body goes on to PHP
//! through the front door (`app::http::proxy`) with its body as it came. Every Subsonic error
//! answers HTTP 200 with its code (`error`), including an endpoint koel doesn't have.
//!
//! Handlers receive the authenticated user and pass it to every library query they run; nothing
//! reads it from anywhere else.

mod error;
mod request;
pub mod resources;
pub mod response;

use axum::body::Body;
use laravel::http::{Method, Request, Response, header};
use laravel::routing::Router;

pub use self::error::{SubsonicError, subsonic_error_for};
pub use self::request::{Format, Input, SubsonicRequest};
use super::errors::SkipBuildHeader;
use super::handlers::subsonic as handlers;
use super::middleware::{add_build_header, add_request_context};
use crate::config::koel::Koel;
use crate::models::User;
use crate::services::subsonic_auth;

/// Every endpoint routes/subsonic.php routes. Any other name under `/rest` is code 70.
pub const ENDPOINTS: [&str; 51] = [
    "ping",
    "getLicense",
    "getMusicFolders",
    "getArtists",
    "getIndexes",
    "getMusicDirectory",
    "getInternetRadioStations",
    "createInternetRadioStation",
    "updateInternetRadioStation",
    "deleteInternetRadioStation",
    "getArtist",
    "getAlbum",
    "getSong",
    "getGenres",
    "search2",
    "search3",
    "getAlbumList",
    "getAlbumList2",
    "stream",
    "getCoverArt",
    "getPlaylists",
    "getPlaylist",
    "createPlaylist",
    "updatePlaylist",
    "deletePlaylist",
    "scrobble",
    "star",
    "unstar",
    "setRating",
    "getStarred",
    "getStarred2",
    "getRandomSongs",
    "getNowPlaying",
    "getUser",
    "getAvatar",
    "getOpenSubsonicExtensions",
    "download",
    "getSongsByGenre",
    "getLyrics",
    "getLyricsBySongId",
    "getArtistInfo",
    "getArtistInfo2",
    "getAlbumInfo",
    "getAlbumInfo2",
    "getPodcasts",
    "getNewestPodcasts",
    "refreshPodcasts",
    "createPodcastChannel",
    "deletePodcastChannel",
    "getPlayQueue",
    "savePlayQueue",
];

const RADIO_ENDPOINTS: [&str; 4] = [
    "getInternetRadioStations",
    "createInternetRadioStation",
    "updateInternetRadioStation",
    "deleteInternetRadioStation",
];

const PODCAST_ENDPOINTS: [&str; 5] = [
    "getPodcasts",
    "getNewestPodcasts",
    "refreshPodcasts",
    "createPodcastChannel",
    "deletePodcastChannel",
];

pub fn routes(route: &mut Router) {
    route
        .middleware(add_request_context)
        .middleware(add_build_header)
        .group(|route| {
            route
                .on(&[Method::GET, Method::POST], "/rest/{endpoint}", dispatch)
                .middleware(super::proxy::limits());
        });
}

/// The endpoints Rust serves; `None` only for a multipart body, which goes on to PHP. `parts` are
/// the request's, for the endpoints that answer with a file, which read its method and headers
/// (`Range`, `If-None-Match`).
async fn serve(
    endpoint: &str,
    request: &SubsonicRequest,
    user: &User,
    parts: &axum::http::request::Parts,
) -> Option<laravel::Result<Response>> {
    let http = || Request::from_http(axum::extract::Request::from_parts(parts.clone(), Body::empty()));

    Some(match endpoint {
        "ping" => handlers::ping(request).await,
        "getLicense" => handlers::get_license(request, user).await,
        "getMusicFolders" => handlers::get_music_folders(request).await,
        "getOpenSubsonicExtensions" => handlers::get_open_subsonic_extensions(request).await,
        "getNowPlaying" => handlers::get_now_playing(request).await,
        "getArtists" => handlers::get_artists(request, user).await,
        "getIndexes" => handlers::get_indexes(request, user).await,
        "getMusicDirectory" => handlers::get_music_directory(request, user).await,
        "getArtist" => handlers::get_artist(request, user).await,
        "getAlbum" => handlers::get_album(request, user).await,
        "getSong" => handlers::get_song(request, user).await,
        "getLyrics" => handlers::get_lyrics(request, user).await,
        "getLyricsBySongId" => handlers::get_lyrics_by_song_id(request, user).await,
        "getArtistInfo" => handlers::get_artist_info(request, user, "artistInfo").await,
        "getArtistInfo2" => handlers::get_artist_info(request, user, "artistInfo2").await,
        "getAlbumInfo" | "getAlbumInfo2" => handlers::get_album_info(request, user).await,
        "star" => handlers::star(request, user).await,
        "unstar" => handlers::unstar(request, user).await,
        "setRating" => handlers::set_rating(request, user).await,
        "getStarred" => handlers::get_starred(request, user).await,
        "getStarred2" => handlers::get_starred2(request, user).await,
        "getGenres" => handlers::get_genres(request, user).await,
        "getAlbumList" => handlers::get_album_list(request, user).await,
        "getAlbumList2" => handlers::get_album_list2(request, user).await,
        "getRandomSongs" => handlers::get_random_songs(request, user).await,
        "getSongsByGenre" => handlers::get_songs_by_genre(request, user).await,
        "search2" => handlers::search2(request, user).await,
        "search3" => handlers::search3(request, user).await,
        "getPlaylists" => handlers::get_playlists(request, user).await,
        "getPlaylist" => handlers::get_playlist(request, user).await,
        "createPlaylist" => handlers::create_playlist(request, user).await,
        "updatePlaylist" => handlers::update_playlist(request, user).await,
        "deletePlaylist" => handlers::delete_playlist(request, user).await,
        "getUser" => handlers::get_user(request, user).await,
        "getAvatar" => handlers::get_avatar(request, user).await,
        "stream" => handlers::stream(request, user, http()).await,
        "download" => handlers::download(request, user, http()).await,
        "getCoverArt" => handlers::get_cover_art(request, user, http()).await,
        "getPodcasts" => handlers::get_podcasts(request, user).await,
        "getNewestPodcasts" => handlers::get_newest_podcasts(request, user).await,
        "refreshPodcasts" => handlers::refresh_podcasts(request, user).await,
        "createPodcastChannel" => handlers::create_podcast_channel(request, user).await,
        "deletePodcastChannel" => handlers::delete_podcast_channel(request, user).await,
        "scrobble" => handlers::scrobble(request, user).await,
        "getPlayQueue" => handlers::get_play_queue(request, user).await,
        "savePlayQueue" => handlers::save_play_queue(request, user).await,
        "getInternetRadioStations" => handlers::get_internet_radio_stations(request, user).await,
        "createInternetRadioStation" => handlers::create_internet_radio_station(request, user).await,
        "updateInternetRadioStation" => handlers::update_internet_radio_station(request, user).await,
        "deleteInternetRadioStation" => handlers::delete_internet_radio_station(request, user).await,
        _ => return None,
    })
}

// The raw request, so a request PHP serves goes on with its body as it came...
async fn dispatch(request: axum::extract::Request) -> laravel::Result<Response> {
    let (parts, body) = request.into_parts();
    let content_type = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_ascii_lowercase);
    let is_post = parts.method == Method::POST;

    // PHP reads multipart fields as input, which this layer doesn't...
    if is_post
        && content_type
            .as_deref()
            .is_some_and(|value| value.starts_with("multipart/"))
    {
        return Ok(super::proxy::forward(Request::from_http(axum::extract::Request::from_parts(parts, body))).await);
    }

    let bytes = axum::body::to_bytes(body, usize::MAX)
        .await
        .map_err(|error| laravel::abort_with(400, error.to_string()))?;
    let request = SubsonicRequest::parse(
        is_post,
        content_type.as_deref(),
        parts.uri.query().unwrap_or_default(),
        &bytes,
    );
    let format = request.format();
    let segment = parts.uri.path().strip_prefix("/rest/").unwrap_or_default().to_owned();

    let Some(endpoint) = endpoint_of(&segment) else {
        // PHP's router finds no route, so the route's middleware, the build header's included, never runs...
        missing_route(&format!("The route rest/{segment} could not be found."));
        let mut response = response::error(&format, &SubsonicError::data_not_found(None));
        response.extensions_mut().insert(SkipBuildHeader);
        return Ok(response);
    };

    let user = match authenticate(&request).await {
        Ok(user) => user,
        Err(error) => return render(&format, error),
    };

    // `radio.enabled` and `podcasts.enabled` throw a `NotFoundHttpException` without a message...
    let config = laravel::config();
    let koel = config.section::<Koel>();
    if (RADIO_ENDPOINTS.contains(&endpoint) && !koel.radio_enabled)
        || (PODCAST_ENDPOINTS.contains(&endpoint) && !koel.podcasts_enabled)
    {
        missing_route("");
        return Ok(response::error(&format, &SubsonicError::data_not_found(None)));
    }

    match serve(endpoint, &request, &user, &parts).await {
        Some(result) => result.or_else(|error| render(&format, error)),
        None => Ok(
            super::proxy::forward(Request::from_http(axum::extract::Request::from_parts(
                parts,
                Body::from(bytes),
            )))
            .await,
        ),
    }
}

/// The endpoint a path segment names: `ping` or `ping.view`, for an endpoint koel has.
fn endpoint_of(segment: &str) -> Option<&'static str> {
    let name = segment.strip_suffix(".view").unwrap_or(segment);

    ENDPOINTS.iter().copied().find(|endpoint| *endpoint == name)
}

/// PHP reports every `NotFoundHttpException` under `rest/*`, so that clients calling endpoints koel
/// lacks show up in the log.
fn missing_route(message: &str) {
    tracing::error!("Missing Subsonic route: {message}");
}

/// The error as a Subsonic error, or as any other error when it has no Subsonic code.
fn render(format: &Format, error: laravel::Error) -> laravel::Result<Response> {
    match subsonic_error_for(&error) {
        Some(subsonic) => Ok(response::error(format, &subsonic)),
        None => Err(error),
    }
}

/// `AuthenticationService::authenticate`, trying the API key, then a username with a token, then
/// a username with a password. Like PHP, an `enc:` password that isn't hex fails before any of
/// them.
async fn authenticate(request: &SubsonicRequest) -> laravel::Result<User> {
    // PHP's truthiness, which takes "0" for false...
    let given = |value: &[u8]| !value.is_empty() && value != b"0";
    let input = |name: &str| request.string(name).unwrap_or_default();

    let password = normalize_password(input("p"))?;
    let (api_key, username, token) = (input("apiKey"), input("u"), input("t"));

    let user = if given(api_key.as_bytes()) {
        subsonic_auth::user_by_api_key(api_key).await?
    } else if given(username.as_bytes()) && given(token.as_bytes()) {
        subsonic_auth::user_by_token(username, token, input("s")).await?
    } else if given(username.as_bytes()) && given(&password) {
        subsonic_auth::user_by_password(username, &password).await?
    } else {
        return Err(SubsonicError::required_parameter_missing(None).into());
    };

    if user.is_pending_deletion() {
        return Err(SubsonicError::invalid_credentials(None).into());
    }

    Ok(user)
}

/// `SubsonicCredentials::normalizePassword`: `enc:` followed by hex is the hex's bytes.
fn normalize_password(password: &str) -> Result<Vec<u8>, SubsonicError> {
    let Some(hex) = password.strip_prefix("enc:") else {
        return Ok(password.as_bytes().to_vec());
    };
    if hex.is_empty() || hex == "0" || hex.len() % 2 != 0 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(SubsonicError::invalid_credentials(None));
    }

    Ok((0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).expect("the pair is hex"))
        .collect())
}

/// The format of a request that never reached [`dispatch`], such as one a global middleware turned
/// away, read from its query string.
pub(super) fn format_of(request: &Request) -> Format {
    SubsonicRequest::parse(false, None, request.uri().query().unwrap_or_default(), b"").format()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_take_an_optional_view_suffix_only() {
        assert_eq!(endpoint_of("ping"), Some("ping"));
        assert_eq!(endpoint_of("getLicense.view"), Some("getLicense"));
        assert_eq!(endpoint_of("ping.json"), None);
        assert_eq!(endpoint_of("Ping"), None);
        assert_eq!(endpoint_of("getTopSongs"), None);
    }

    #[test]
    fn enc_passwords_are_hex() {
        assert_eq!(normalize_password("secret").unwrap(), b"secret");
        assert_eq!(normalize_password("enc:736563726574").unwrap(), b"secret");
        for bad in ["enc:", "enc:0", "enc:abc", "enc:zz"] {
            assert_eq!(normalize_password(bad).unwrap_err().code, 40, "{bad}");
        }
    }
}
