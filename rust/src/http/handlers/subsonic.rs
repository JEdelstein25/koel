//! The Subsonic endpoints Rust serves (app/Http/Controllers/Subsonic), dispatched by
//! `app::http::subsonic`, which authenticated `user`.

use laravel::db::col;
use laravel::http::header::HeaderValue;
use laravel::http::{Method, Redirect, Request, Response, StatusCode, header};
use laravel::model::{ModelList, ModelNotFound};
use laravel::prelude::*;
use laravel::time::tz::Offset;
use serde_json::{Map, Value, json};

use crate::config::koel::Koel;
use crate::enums::PlayableType;
use crate::helpers::{php, php_date, resource_path};
use crate::http::subsonic::{Input, SubsonicError, SubsonicRequest, resources, response};
use crate::media::image::ImageStorage;
use crate::models::{Album, Artist, Favoriteable, Playlist, Podcast, Role, Song, User, UuidKey};
use crate::policies::{PlaylistPolicy, SongPolicy, UserPolicy};
use crate::queries::{InUserContext, Viewer};
use crate::repositories::{albums, artists, genres, podcasts, songs, users};
use crate::rules::{SafeUrl, is_int_text, is_numeric, is_url};
use crate::services::streamer::{RequestedStreamingConfig, Streamer, local};
use crate::services::{
    download_service, favorite_service, library_summary_service, license, podcast_service, rating_service,
};

/// `PingController`.
pub async fn ping(request: &SubsonicRequest) -> laravel::Result<Response> {
    Ok(response::ok(&request.format(), json!({})))
}

/// `GetLicenseController`: always valid, for the user's email.
pub async fn get_license(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    Ok(response::ok(
        &request.format(),
        json!({ "license": { "valid": true, "email": user.email } }),
    ))
}

/// `GetMusicFoldersController`: koel has one library.
pub async fn get_music_folders(request: &SubsonicRequest) -> laravel::Result<Response> {
    Ok(response::ok(
        &request.format(),
        json!({ "musicFolders": { "musicFolder": [{ "id": 1, "name": "Music" }] } }),
    ))
}

/// `GetOpenSubsonicExtensionsController`.
pub async fn get_open_subsonic_extensions(request: &SubsonicRequest) -> laravel::Result<Response> {
    Ok(response::ok(
        &request.format(),
        json!({
            "openSubsonicExtensions": [
                { "name": "apiKeyAuthentication", "versions": [1] },
                { "name": "songLyrics", "versions": [1] },
            ],
        }),
    ))
}

/// `GetNowPlayingController`: koel doesn't track what's playing, so it's always empty.
pub async fn get_now_playing(request: &SubsonicRequest) -> laravel::Result<Response> {
    Ok(response::ok(&request.format(), json!({ "nowPlaying": {} })))
}

/// `GetUserController`: the user themselves, or, for a user who may manage users, another user of
/// their organization.
pub async fn get_user(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let username = username(request)?;

    let target = if user.email == username {
        user.clone()
    } else {
        if !UserPolicy::manage(user).await? {
            return Err(laravel::abort(403));
        }

        users::find_one_by_email_in_organization(username, &user.organization_id)
            .await?
            .ok_or_else(|| laravel::abort(404))?
    };

    Ok(response::ok(
        &request.format(),
        json!({ "user": user_resource(&target).await? }),
    ))
}

/// `GetAvatarController`: the raw avatar file of a user of the same organization, with the headers
/// of Laravel's `FilesystemAdapter::response`.
pub async fn get_avatar(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let target = users::find_one_by_email_in_organization(username(request)?, &user.organization_id)
        .await?
        .ok_or_else(|| laravel::abort(404))?;

    if !target.has_custom_avatar() {
        return Err(SubsonicError::data_not_found(Some("Avatar not set.")).into());
    }

    let file_name = target.avatar.as_deref();
    let storage = laravel::resolve::<ImageStorage>().await?;
    let Some(bytes) = storage.get(file_name).await? else {
        return Err(SubsonicError::data_not_found(Some("Avatar file not found.")).into());
    };

    image_response(file_name.unwrap_or_default(), bytes).await
}

/// Laravel's `FilesystemAdapter::response` for an image: its bytes with its type, length and an
/// `inline` disposition.
async fn image_response(file_name: &str, bytes: laravel::storage::Bytes) -> laravel::Result<Response> {
    let content_type = ImageStorage::mime_type(file_name).await?;

    let length = bytes.len();
    let mut response = Response::new(axum::body::Body::from(bytes));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::try_from(content_type)?);
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::try_from(format!("inline; filename={}", disposition_value(file_name)))?,
    );

    Ok(response)
}

/// Symfony's `HeaderUtils::quote`: a token as is, anything else quoted.
fn disposition_value(file_name: &str) -> String {
    let is_token = !file_name.is_empty()
        && file_name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte));
    if is_token {
        return file_name.to_owned();
    }

    format!("\"{}\"", file_name.replace('\\', "\\\\").replace('"', "\\\""))
}

/// `GetUserRequest`: `username` is a required string.
fn username(request: &SubsonicRequest) -> laravel::Result<&str> {
    request
        .string("username")
        .ok_or_else(|| SubsonicError::required_parameter_missing(None).into())
}

/// app/Http/Responses/Subsonic/Resources/UserResource.php.
async fn user_resource(user: &User) -> laravel::Result<serde_json::Value> {
    let role = user.role().await?;
    let is_admin = role == Role::Admin;
    let can_manage = is_admin || role == Role::Manager;

    Ok(json!({
        "username": user.email,
        "email": user.email,
        "scrobblingEnabled": true,
        "adminRole": is_admin,
        "settingsRole": true,
        "downloadRole": true,
        "uploadRole": can_manage,
        "playlistRole": true,
        "coverArtRole": can_manage,
        "commentRole": false,
        "podcastRole": true,
        "streamRole": true,
        "jukeboxRole": false,
        "shareRole": false,
    }))
}

/// `StreamController`: the song through section #5's [`Streamer`]. `maxBitRate` transcodes at that
/// bit rate unless `format` is `raw`, which never transcodes; `timeOffset` is read by no adapter.
pub async fn stream(request: &SubsonicRequest, user: &User, http: Request) -> laravel::Result<Response> {
    let id = validate_stream_request(request)?;
    let song = find_song(id, user).await?;
    user.authorize(SongPolicy::access, &song).await?;

    // `$request->integer('maxBitRate') ?: null`.
    let max_bit_rate = match request.input("maxBitRate") {
        Some(Input::Text(text)) => text.trim().parse::<i64>().ok(),
        Some(Input::Number(number)) => number.as_i64().or_else(|| number.as_f64().map(|float| float as i64)),
        _ => None,
    }
    .filter(|bit_rate| *bit_rate != 0);
    let wants_original = request.string("format") == Some("raw");
    let start_time = match request.input("timeOffset") {
        Some(Input::Text(text)) => text.trim().parse().unwrap_or_default(),
        Some(Input::Number(number)) => number.as_f64().unwrap_or_default(),
        _ => 0.0,
    };

    let config = RequestedStreamingConfig {
        transcode: max_bit_rate.is_some() && !wants_original,
        bit_rate: max_bit_rate,
        start_time,
        client_lossless_formats: Vec::new(),
        stream_original: wants_original,
    };

    let response = Streamer::new(song, Some(config)).await?.stream(http).await?;
    // A file that isn't there is the streamer's `abort(404)`, which a browser sees as koel's 404
    // page and a Subsonic client as code 70.
    if response.status() == StatusCode::NOT_FOUND {
        return Err(laravel::abort(404));
    }

    Ok(response)
}

/// `DownloadController`: the original file through section #5's download service, when
/// `ALLOW_DOWNLOAD` is on (code 50 otherwise).
pub async fn download(request: &SubsonicRequest, user: &User, http: Request) -> laravel::Result<Response> {
    let id = validate_id(request)?;
    if !laravel::config().section::<Koel>().allow_download {
        return Err(laravel::abort(403));
    }

    let song = find_song(id, user).await?;
    user.authorize(SongPolicy::access, &song).await?;

    match download_service::get_downloadable(&song).await? {
        Some(downloadable) => downloadable.to_response(&http).await,
        None => Err(laravel::abort(404)),
    }
}

/// `GetCoverArtController`: the id as an album, an artist, a podcast or a playlist, in that order.
/// A podcast's image is a redirect; any other image is the stored file with its name as the
/// ETag, or koel's default cover when there's no file.
pub async fn get_cover_art(request: &SubsonicRequest, user: &User, http: Request) -> laravel::Result<Response> {
    let id = validate_id(request)?;
    let viewer = Viewer::new(user, license::edition().await?).await?;

    let file_name = if let Some(album) = albums::find_one(id, &viewer).await? {
        album.model.cover
    } else if let Some(artist) = artists::find_one(id, &viewer).await? {
        artist
            .model
            .image
            .filter(|image| php::truthy(image))
            .or(artist.album_cover)
    } else if let Some(podcast) = Podcast::find(UuidKey::new(id)).await? {
        if php::truthy(&podcast.image) {
            return Ok(Response::new(Redirect::to(podcast.image)));
        }
        None
    } else if let Some(playlist) = Playlist::find(UuidKey::new(id)).await? {
        user.authorize(PlaylistPolicy::access, &playlist).await?;
        playlist.cover
    } else {
        return Err(SubsonicError::data_not_found(Some("Cover art not found.")).into());
    };

    let storage = laravel::resolve::<ImageStorage>().await?;
    let Some(bytes) = storage.get(file_name.as_deref()).await? else {
        return local::file_response(&resource_path("assets/img/covers/default.png"), &http).await;
    };
    let file_name = file_name.unwrap_or_default();

    // `setEtag($fileName)` and `isNotModified($request)`, which answers only GET and HEAD.
    let etag = if file_name.starts_with('"') {
        file_name.clone()
    } else {
        format!("\"{file_name}\"")
    };
    let cacheable = matches!(*http.method(), Method::GET | Method::HEAD);
    let not_modified = cacheable
        && http
            .header("if-none-match")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|tag| !tag.is_empty())
            .any(|tag| tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag.strip_prefix("W/").unwrap_or(&etag));

    let mut response = image_response(&file_name, bytes).await?;
    response
        .headers_mut()
        .insert(header::ETAG, HeaderValue::try_from(etag)?);
    if not_modified {
        // `setNotModified`: no body and none of the content headers.
        let (mut parts, _) = response.into_http().into_parts();
        parts.status = StatusCode::NOT_MODIFIED;
        for name in [header::CONTENT_TYPE, header::CONTENT_LENGTH] {
            parts.headers.remove(name);
        }
        return Ok(Response::from_http(axum::http::Response::from_parts(
            parts,
            axum::body::Body::empty(),
        )));
    }

    Ok(response)
}

/// `GetArtistsController`: the album artists by letter.
pub async fn get_artists(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let artists = artists::get_all(&viewer(user).await?).await?;

    Ok(response::ok(
        &request.format(),
        json!({ "artists": resources::indexes(&artists) }),
    ))
}

/// `GetIndexesController`: `getArtists` under `indexes`, with when an artist last changed, in
/// milliseconds (now when there's none).
pub async fn get_indexes(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let artists = artists::get_all(&viewer(user).await?).await?;
    let last_modified = match artists.iter().filter_map(|row| row.model.updated).max() {
        Some(updated) => Offset::UTC.to_timestamp(updated)?,
        None => laravel::now().timestamp(),
    }
    .as_millisecond();

    let mut indexes = resources::indexes(&artists);
    indexes.insert("lastModified".into(), json!(last_modified));

    Ok(response::ok(&request.format(), json!({ "indexes": indexes })))
}

/// `GetMusicDirectoryController`: an album's songs, else an artist's albums.
pub async fn get_music_directory(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let id = validate_id(request)?;
    let viewer = viewer(user).await?;

    let directory = if let Some(album) = albums::find_one(id, &viewer).await? {
        let songs = songs::get_by_album(album.model.id.as_str(), &viewer).await?;
        resources::album_directory(&album.model, &songs)
    } else if let Some(artist) = artists::find_one(id, &viewer).await? {
        let albums = albums::get_by_artist(artist.model.id.as_str(), &viewer).await?;
        resources::artist_directory(&artist.model, &albums)
    } else {
        return Err(SubsonicError::data_not_found(Some("Directory not found.")).into());
    };

    Ok(response::ok(&request.format(), json!({ "directory": directory })))
}

/// `GetArtistController`: the artist with the albums they have or appear on.
pub async fn get_artist(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let id = validate_id(request)?;
    let viewer = viewer(user).await?;

    let artist = artists::get_one(id, &viewer).await?;
    let albums = albums_with_artists(albums::get_by_artist(artist.model.id.as_str(), &viewer).await?).await?;
    let ids: Vec<String> = albums.iter().map(|row| row.model.id.to_string()).collect();
    let totals = albums::get_song_counts_and_lengths(&ids).await?;

    // `['albumCount' => ...] + ArtistResource::toArray(...)`: the count comes first and stays.
    let mut payload = Map::new();
    payload.insert("albumCount".into(), json!(albums.len()));
    for (key, value) in resources::artist(&artist) {
        payload.entry(key).or_insert(value);
    }
    payload.insert(
        "album".into(),
        albums
            .iter()
            .map(|row| {
                let (count, length) = totals.get(row.model.id.as_str()).copied().unwrap_or_default();
                Value::Object(resources::album(row, count, length))
            })
            .collect(),
    );

    Ok(response::ok(&request.format(), json!({ "artist": payload })))
}

/// `GetAlbumController`: the album with its songs.
pub async fn get_album(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let id = validate_id(request)?;
    let viewer = viewer(user).await?;

    let album = albums_with_artists(vec![albums::get_one(id, &viewer).await?])
        .await?
        .remove(0);
    let album_id = album.model.id.to_string();
    let (count, length) = albums::get_song_counts_and_lengths(std::slice::from_ref(&album_id))
        .await?
        .get(&album_id)
        .copied()
        .unwrap_or_default();
    let songs = songs::get_by_album(&album_id, &viewer).await?;

    let mut payload = resources::album(&album, count, length);
    payload.insert(
        "song".into(),
        songs.iter().map(|row| Value::Object(resources::song(row))).collect(),
    );

    Ok(response::ok(&request.format(), json!({ "album": payload })))
}

/// `GetSongController`.
pub async fn get_song(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let id = validate_id(request)?;
    let song = songs::get_one(id, &viewer(user).await?).await?;

    Ok(response::ok(
        &request.format(),
        json!({ "song": resources::song(&song) }),
    ))
}

/// `StarController`.
pub async fn star(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    set_favorites(request, user, true).await
}

/// `UnstarController`.
pub async fn unstar(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    set_favorites(request, user, false).await
}

/// `StarController` and `UnstarController`: `FavoriteTargetResolver` resolves `id`, `albumId` and
/// `artistId` to the songs, albums and artists the user may see, and `FavoriteService` batch
/// favorites or unfavorites them.
async fn set_favorites(request: &SubsonicRequest, user: &User, favorite: bool) -> laravel::Result<Response> {
    let (song_ids, album_ids, artist_ids) = favorite_request(request)?;

    if !(song_ids.is_empty() && album_ids.is_empty() && artist_ids.is_empty()) {
        let viewer = viewer(user).await?;
        let songs: Vec<Song> = songs::get_many(&song_ids, true, &viewer)
            .await?
            .into_iter()
            .map(|row| row.model)
            .collect();
        let albums: Vec<Album> = albums::get_many(&album_ids, true, &viewer)
            .await?
            .into_iter()
            .map(|row| row.model)
            .collect();
        let artists: Vec<Artist> = artists::get_many(&artist_ids, true, &viewer)
            .await?
            .into_iter()
            .map(|row| row.model)
            .collect();

        // The resolver pushes songs first, then albums, then artists, each in request order.
        let mut targets: Vec<&dyn Favoriteable> = Vec::new();
        targets.extend(songs.iter().map(|song| song as &dyn Favoriteable));
        targets.extend(albums.iter().map(|album| album as &dyn Favoriteable));
        targets.extend(artists.iter().map(|artist| artist as &dyn Favoriteable));

        if !targets.is_empty() {
            if favorite {
                favorite_service::batch_favorite(&targets, user).await?;
            } else {
                favorite_service::batch_undo_favorite(&targets, user).await?;
            }
        }
    }

    Ok(response::ok(&request.format(), json!({})))
}

/// `SetRatingController`: rates the song, or the album, or the artist the id names; 0 clears.
pub async fn set_rating(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let id = validate_id(request)?;
    let rating = validate_rating(request)?;
    let viewer = viewer(user).await?;

    enum RateableEntity {
        Song(Box<Song>),
        Album(Album),
        Artist(Artist),
    }

    let Some(entity) = (match (
        songs::find_one(id, &viewer).await?,
        albums::find_one(id, &viewer).await?,
        artists::find_one(id, &viewer).await?,
    ) {
        (Some(song), _, _) => Some(RateableEntity::Song(Box::new(song.model))),
        (_, Some(album), _) => Some(RateableEntity::Album(album.model)),
        (_, _, Some(artist)) => Some(RateableEntity::Artist(artist.model)),
        _ => None,
    }) else {
        return Err(laravel::Error::from(ModelNotFound {
            model: "Subsonic",
            key: Some(id.to_owned()),
        }));
    };

    match entity {
        RateableEntity::Song(song) => rating_service::set_rating(&*song, user, rating).await?,
        RateableEntity::Album(album) => rating_service::set_rating(&album, user, rating).await?,
        RateableEntity::Artist(artist) => rating_service::set_rating(&artist, user, rating).await?,
    }

    Ok(response::ok(&request.format(), json!({})))
}

/// `GetStarredController`: `GetStarred2Controller`'s body under `starred`.
pub async fn get_starred(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    starred(request, user, "starred").await
}

/// `GetStarred2Controller`: the user's favorited artists (with their album counts), albums (with
/// their song counts and durations) and songs (only of type song), in the order they arranged
/// them.
pub async fn get_starred2(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    starred(request, user, "starred2").await
}

async fn starred(request: &SubsonicRequest, user: &User, key: &str) -> laravel::Result<Response> {
    let viewer = viewer(user).await?;

    let mut artists = artists::get_favorites(None, 0, &viewer).await?;
    // `loadCount('albums')` counts every album, whatever the viewer may see, over the context
    // query's count of the albums the artist has or appears on.
    let artist_ids: Vec<String> = artists.iter().map(|row| row.id.to_string()).collect();
    let album_counts = artists::get_album_counts(&artist_ids).await?;
    for row in &mut artists {
        row.albums_count = album_counts.get(row.model.id.as_str()).copied().unwrap_or(0);
    }

    let albums = albums_with_artists(albums::get_favorites(None, 0, &viewer).await?).await?;
    let album_ids: Vec<String> = albums.iter().map(|row| row.model.id.to_string()).collect();
    let totals = albums::get_song_counts_and_lengths(&album_ids).await?;

    let songs = songs::get_favorites(&viewer, Some(PlayableType::Song)).await?;

    Ok(response::ok(
        &request.format(),
        json!({
            key: {
                "artist": artists.iter().map(resources::artist).collect::<Vec<_>>(),
                "album": albums
                    .iter()
                    .map(|row| {
                        let (count, length) = totals
                            .get(row.model.id.as_str())
                            .copied()
                            .unwrap_or_default();
                        resources::album(row, count, length)
                    })
                    .collect::<Vec<_>>(),
                "song": songs.iter().map(resources::song).collect::<Vec<_>>(),
            },
        }),
    ))
}

/// `FavoriteRequest`: each of `id`, `albumId` and `artistId` is `Arr::wrap`ped into an array of
/// strings first, so a single value is a list of one and a missing or empty one an empty list.
/// Every item must then be a string; an empty item is skipped, so it passes, and a number,
/// boolean, null or nested array fails with code 10. An object's values are the items, as
/// Laravel's `id.*` walks the array's values whatever its keys.
fn favorite_request(request: &SubsonicRequest) -> laravel::Result<(Vec<String>, Vec<String>, Vec<String>)> {
    let strings = |name: &str| -> laravel::Result<Vec<String>> {
        let of = |item: &Input| -> Result<String, SubsonicError> {
            match item {
                Input::Text(text) => Ok(text.clone()),
                _ => Err(SubsonicError::required_parameter_missing(None)),
            }
        };

        match request.input(name) {
            None | Some(Input::Null) => Ok(Vec::new()),
            Some(Input::Text(text)) => Ok(vec![text.clone()]),
            Some(Input::List(items)) => items
                .iter()
                .map(|item| {
                    item.clone()
                        .ok_or_else(|| SubsonicError::required_parameter_missing(None))
                })
                .collect::<Result<Vec<_>, _>>()
                .map_err(laravel::Error::from),
            Some(Input::Other(children)) => children
                .iter()
                .map(of)
                .collect::<Result<Vec<_>, _>>()
                .map_err(laravel::Error::from),
            Some(Input::Number(_) | Input::Bool(_)) => Err(SubsonicError::required_parameter_missing(None).into()),
        }
    };

    Ok((strings("id")?, strings("albumId")?, strings("artistId")?))
}

/// `SetRatingRequest`'s `rating`: a required whole number between 0 and 5, cast to an int after
/// the rules. A text must be Laravel's `integer` (`FILTER_VALIDATE_INT`, which takes `+4` but
/// not `04` or `1e2`), and a JSON number must be whole (`4.0` passes, `4.5` doesn't); a boolean,
/// list, nested array, null or missing value fails, as code 10.
fn validate_rating(request: &SubsonicRequest) -> laravel::Result<i64> {
    let missing = || SubsonicError::required_parameter_missing(None);

    let rating = match request.input("rating") {
        Some(Input::Text(text)) if is_numeric(text) && is_int_text(text) => {
            text.parse::<i64>().map_err(|_| missing())?
        }
        Some(Input::Number(number)) => {
            let value = number.as_f64().unwrap_or_default();
            if value.fract() != 0.0 {
                return Err(missing().into());
            }
            value as i64
        }
        _ => return Err(missing().into()),
    };

    if !(0..=5).contains(&rating) {
        return Err(missing().into());
    }

    Ok(rating)
}

/// `GetGenresController`: the user's genres with their song and album counts.
pub async fn get_genres(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let viewer = viewer(user).await?;
    let album_counts = genres::get_album_counts_by_genre(&viewer).await?;
    let genres: Vec<Value> = library_summary_service::get_genre_summaries(&viewer)
        .await?
        .iter()
        .map(|genre| {
            let album_count = album_counts.get(&genre.public_id).copied().unwrap_or(0);
            Value::Object(resources::genre(genre, album_count))
        })
        .collect();

    Ok(response::ok(
        &request.format(),
        json!({ "genres": { "genre": genres } }),
    ))
}

async fn viewer(user: &User) -> laravel::Result<Viewer> {
    Viewer::new(user, license::edition().await?).await
}

/// The albums with their artist, which `AlbumResource` reads for `isCompilation`.
async fn albums_with_artists(rows: Vec<InUserContext<Album>>) -> laravel::Result<Vec<InUserContext<Album>>> {
    let (mut albums, rows): (Vec<Album>, Vec<InUserContext<()>>) = rows.into_iter().map(|row| row.take_model()).unzip();
    albums.load(Album::artist).await?;

    Ok(rows
        .into_iter()
        .zip(albums)
        .map(|(row, album)| row.with_model(album))
        .collect())
}

/// `IdRequest`: `id` is a required string.
fn validate_id(request: &SubsonicRequest) -> laravel::Result<&str> {
    request
        .string("id")
        .ok_or_else(|| SubsonicError::required_parameter_missing(None).into())
}

/// `StreamRequest`: `IdRequest`'s rules, with `maxBitRate` a whole number at least 0 and
/// `timeOffset` a number at least 0 when present (a present but empty value fails them), and
/// `format` text.
fn validate_stream_request(request: &SubsonicRequest) -> laravel::Result<&str> {
    let id = validate_id(request);
    let number = |name: &str, integer: bool| match request.input(name) {
        None => true,
        Some(Input::Text(text)) => {
            is_numeric(text)
                && (!integer || is_int_text(text))
                && text.trim().parse::<f64>().is_ok_and(|value| value >= 0.0)
        }
        Some(Input::Number(number)) => {
            let value = number.as_f64().unwrap_or_default();
            (!integer || value.fract() == 0.0) && value >= 0.0
        }
        Some(_) => false,
    };
    let format = matches!(request.input("format"), None | Some(Input::Text(_)));

    if number("maxBitRate", true) && number("timeOffset", false) && format {
        id
    } else {
        Err(SubsonicError::required_parameter_missing(None).into())
    }
}

/// `SongRepository::getOne`: the song when the user may see it, else a 404 (code 70).
async fn find_song(id: &str, user: &User) -> laravel::Result<Song> {
    let viewer = Viewer::new(user, license::edition().await?).await?;

    songs::get_one_accessible_without_relations(id, &viewer).await
}

/// `GetPodcastsController`: the podcasts the user subscribes to, or the one with `id`, each with
/// every episode unless `includeEpisodes` is false.
pub async fn get_podcasts(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    // `GetPodcastsRequest`: `id` is a nullable string, and `includeEpisodes` is
    // `filter_var`'d to a boolean before its `boolean` rule runs, so that rule always passes.
    let id = match request.input("id") {
        None | Some(Input::Null) => None,
        Some(Input::Text(id)) => Some(id.as_str()),
        Some(_) => return Err(SubsonicError::required_parameter_missing(None).into()),
    };
    let include_episodes = request.input("includeEpisodes").is_none_or(filter_validate_boolean);

    let viewer = Viewer::new(user, license::edition().await?).await?;
    let podcasts: Vec<Podcast> = match id.filter(|id| php::truthy(id)) {
        Some(id) => podcasts::get_many(&[id], false, &viewer).await?,
        None => podcasts::get_all_subscribed_by_user(false, &viewer).await?,
    }
    .into_iter()
    .map(|podcast| podcast.podcast.model)
    .collect();

    // `$podcasts->load(['episodes'])`: every episode of the podcasts in one query, newest first.
    let episodes = if include_episodes && !podcasts.is_empty() {
        let ids: Vec<UuidKey> = podcasts.iter().map(|podcast| podcast.id.clone()).collect();
        Song::query()
            .filter(Song::podcast_id.is_in(ids))
            .order_by(col("created_at").desc())
            .get()
            .await?
    } else {
        Vec::new()
    };

    let mut channels = Vec::with_capacity(podcasts.len());
    for podcast in &podcasts {
        let mut channel = podcast_channel_resource(podcast);
        if include_episodes {
            channel["episode"] = episodes
                .iter()
                .filter(|episode| episode.podcast_id.as_ref() == Some(&podcast.id))
                .map(podcast_episode_resource)
                .collect::<laravel::Result<_>>()?;
        }
        channels.push(channel);
    }

    Ok(response::ok(
        &request.format(),
        json!({ "podcasts": { "channel": channels } }),
    ))
}

/// `GetNewestPodcastsController`: the `count` (20) newest episodes of the user's podcasts.
pub async fn get_newest_podcasts(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    // `GetNewestPodcastsRequest` casts `count` with `(int)` before its `min:1` rule.
    let count = match request.input("count") {
        None => 20,
        Some(Input::Null) => 0,
        Some(Input::Text(text)) => php::intval(text),
        #[allow(clippy::cast_possible_truncation, reason = "PHP's (int) of a float")]
        Some(Input::Number(number)) => number
            .as_i64()
            .unwrap_or_else(|| number.as_f64().unwrap_or_default() as i64),
        Some(Input::Bool(value)) => i64::from(*value),
        Some(Input::List(items)) => i64::from(!items.is_empty()),
        Some(Input::Other(_)) => 1,
    };
    let Ok(count) = u64::try_from(count) else {
        return Err(SubsonicError::required_parameter_missing(None).into());
    };
    if count == 0 {
        return Err(SubsonicError::required_parameter_missing(None).into());
    }

    let viewer = Viewer::new(user, license::edition().await?).await?;
    let episodes = songs::get_newest_episodes_for_user(count, &viewer)
        .await?
        .iter()
        .map(|row| podcast_episode_resource(&row.model))
        .collect::<laravel::Result<Vec<_>>>()?;

    Ok(response::ok(
        &request.format(),
        json!({ "newestPodcasts": { "episode": episodes } }),
    ))
}

/// `RefreshPodcastsController`: refreshes each of the user's podcasts, logging the ones that fail.
pub async fn refresh_podcasts(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let viewer = Viewer::new(user, license::edition().await?).await?;

    for podcast in podcasts::get_all_subscribed_by_user(false, &viewer).await? {
        let id = podcast.id.to_string();
        if let Err(error) = podcast_service::refresh_podcast(podcast.podcast.model).await {
            tracing::warn!("Failed to refresh podcast {id}: {error}");
        }
    }

    Ok(response::ok(&request.format(), json!({})))
}

/// `CreatePodcastChannelController`: subscribes the user to the feed at `url`.
pub async fn create_podcast_channel(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    // `CreatePodcastChannelRequest`: `required`, `string`, `url` and `SafeUrl`.
    let url = match request.input("url") {
        Some(Input::Text(url)) if is_url(url) && SafeUrl::passes(url).await? => url,
        _ => return Err(SubsonicError::required_parameter_missing(None).into()),
    };

    // The service's own exceptions aren't Subsonic errors, so they are PHP's 500.
    podcast_service::add_podcast(url, user).await?;

    Ok(response::ok(&request.format(), json!({})))
}

/// `DeletePodcastChannelController`: unsubscribes the user from one of their podcasts.
pub async fn delete_podcast_channel(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let id = validate_id(request)?;
    let viewer = Viewer::new(user, license::edition().await?).await?;
    let Some(podcast) = podcasts::get_many(&[id], false, &viewer).await?.into_iter().next() else {
        return Err(SubsonicError::data_not_found(Some("Podcast not found.")).into());
    };
    let podcast = podcast.podcast.model;

    // PHP registers `DeletePodcastIfNoSubscribers` twice (in `EventServiceProvider` and through
    // event discovery); on the sync queue its second run can't load the podcast the first deleted,
    // so PHP answers code 70 after the deletion. Rust runs the job once and answers ok (approved
    // by Jesse, 2026-12-03).
    podcast_service::unsubscribe_user_from_podcast(user, &podcast).await?;

    Ok(response::ok(&request.format(), json!({})))
}

/// `filter_var($value, FILTER_VALIDATE_BOOLEAN)`: `1`, `true`, `on` and `yes` (trimmed, in any
/// case) are true; anything else, an array included, is false.
fn filter_validate_boolean(input: &Input) -> bool {
    match input {
        Input::Text(text) => matches!(php::trim(text).to_lowercase().as_str(), "1" | "true" | "on" | "yes"),
        Input::Number(number) => number.as_f64() == Some(1.0),
        Input::Bool(value) => *value,
        Input::Null | Input::List(_) | Input::Other(_) => false,
    }
}

/// app/Http/Responses/Subsonic/Resources/PodcastChannelResource.php, without episodes.
fn podcast_channel_resource(podcast: &Podcast) -> serde_json::Value {
    json!({
        "id": podcast.id,
        "url": podcast.url,
        "title": podcast.title,
        "description": php::truthy(&podcast.description).then_some(&podcast.description),
        "coverArt": podcast.id,
        "originalImageUrl": php::truthy(&podcast.image).then_some(&podcast.image),
        "status": "completed",
    })
}

/// app/Http/Responses/Subsonic/Resources/PodcastEpisodeResource.php.
fn podcast_episode_resource(episode: &Song) -> laravel::Result<serde_json::Value> {
    // `created_at->toIso8601String()`, in koel's UTC.
    let created = episode
        .created
        .ok_or_else(|| laravel::Error::msg("the episode has no created_at"))?
        .strftime("%Y-%m-%dT%H:%M:%S+00:00")
        .to_string();
    // `pubDate->format('c')`, in the offset the feed gave.
    let publish_date = episode
        .episode_metadata
        .pub_date
        .as_deref()
        .and_then(php_date::create_from_rfc2822)
        .map_or_else(|| created.clone(), |date| date.to_iso8601());
    // `pathinfo($path, PATHINFO_EXTENSION) ?: null`.
    let suffix = episode
        .path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .and_then(|base| base.rfind('.').map(|dot| &base[dot + 1..]))
        .filter(|suffix| php::truthy(suffix));

    #[allow(clippy::cast_possible_truncation, reason = "PHP's (int) round(..)")]
    let duration = episode.length.round() as i64;

    Ok(json!({
        "id": episode.id,
        "streamId": episode.id,
        "channelId": episode.podcast_id,
        "parent": episode.podcast_id,
        "isDir": false,
        "title": episode.title(),
        "description": episode.episode_metadata.description,
        "coverArt": episode.podcast_id,
        "size": episode.file_size,
        "contentType": episode.mime_type,
        "suffix": suffix,
        "duration": duration,
        "created": created,
        "publishDate": publish_date,
        "status": "completed",
        "type": "podcast",
        "isVideo": false,
    }))
}
