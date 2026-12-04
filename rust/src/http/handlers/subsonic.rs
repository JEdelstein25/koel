//! The Subsonic endpoints Rust serves (app/Http/Controllers/Subsonic), dispatched by
//! `app::http::subsonic`, which authenticated `user`.

use laravel::db::{self, col};
use laravel::http::header::HeaderValue;
use laravel::http::{Method, Redirect, Request, Response, StatusCode, header};
use laravel::model::{ModelList, ModelNotFound};
use laravel::prelude::*;
use laravel::time::tz::Offset;
use laravel::validation::{Validate, ValidationError};
use serde_json::{Map, Value, json};

use crate::config::koel::Koel;
use crate::enums::PlayableType;
use crate::events::PlaybackStarted;
use crate::helpers::{php, php_date, resource_path};
use crate::http::handlers::hidden_songs::php_text;
use crate::http::subsonic::{Input, SubsonicError, SubsonicRequest, resources, response};
use crate::jobs::Scrobble;
use crate::media::image::ImageStorage;
use crate::models::{Album, Artist, Favoriteable, Playlist, Podcast, RadioStation, Role, Song, User, UuidKey};
use crate::policies::{PlaylistPolicy, RadioStationPolicy, SongPolicy, UserPolicy};
use crate::queries::{InUserContext, Viewer};
use crate::repositories::{albums, artists, genres, playlists, podcasts, radio_stations, songs, users};
use crate::rules::{HasAudioContentType, SafeUrl, is_int_text, is_numeric, is_url};
use crate::services::streamer::{RequestedStreamingConfig, Streamer, local};
use crate::services::{
    download_service, favorite_service, integrations::encyclopedia_service, interaction_service,
    library_summary_service, license, playlist_service, podcast_service, queue_service, radio_service, rating_service,
    scrobble_service,
};
use crate::values::ParsedLyrics;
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

/// `GetAlbumListController` (v1): the albums of one `type` as `<child>` directory entries.
pub async fn get_album_list(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let albums = load_albums_by_type(request, user).await?;

    Ok(response::ok(
        &request.format(),
        json!({ "albumList": { "album": albums
            .iter()
            .map(|row| Value::Object(resources::album_child(&row.model)))
            .collect::<Vec<_>>() } }),
    ))
}

/// `GetAlbumList2Controller`: the albums of one `type` as full `AlbumID3` entries, with each
/// album's song count and duration over every owner's songs (`loadCount`/`loadSum`).
pub async fn get_album_list2(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let albums = load_albums_by_type(request, user).await?;
    let ids: Vec<String> = albums.iter().map(|row| row.model.id.to_string()).collect();
    let totals = albums::get_song_counts_and_lengths(&ids).await?;
    let albums = albums_with_artists(albums).await?;

    Ok(response::ok(
        &request.format(),
        json!({ "albumList2": { "album": albums
            .iter()
            .map(|row| {
                let (count, length) = totals.get(row.model.id.as_str()).copied().unwrap_or_default();
                Value::Object(resources::album(row, count, length))
            })
            .collect::<Vec<_>>() } }),
    ))
}

/// `LoadsAlbumsByType`: the validated parameters dispatched onto the album repository.
async fn load_albums_by_type(request: &SubsonicRequest, user: &User) -> laravel::Result<Vec<InUserContext<Album>>> {
    let parameters = album_list_parameters(request)?;
    let viewer = viewer(user).await?;

    Ok(match parameters.list_type {
        "newest" => albums::get_recently_added(parameters.size, parameters.offset, &viewer).await?,
        "frequent" => albums::get_most_played(parameters.size, parameters.offset, &viewer).await?,
        "random" => albums::get_random(parameters.size, &viewer).await?,
        "starred" => albums::get_favorites(Some(parameters.size), parameters.offset, &viewer).await?,
        "recent" => albums::get_recently_played(parameters.size, parameters.offset, &viewer).await?,
        "highest" => albums::get_highest_rated(parameters.size, parameters.offset, &viewer).await?,
        "byYear" => {
            albums::get_by_year_range(
                parameters.from_year.expect("`byYear` requires the years"),
                parameters.to_year.expect("`byYear` requires the years"),
                parameters.size,
                parameters.offset,
                &viewer,
            )
            .await?
        }
        "byGenre" => {
            albums::get_by_genre(
                parameters.genre.expect("`byGenre` requires the genre"),
                parameters.size,
                parameters.offset,
                &viewer,
            )
            .await?
        }
        "alphabeticalByName" => {
            albums::get_ordered("albums.name", "asc", parameters.size, parameters.offset, &viewer).await?
        }
        "alphabeticalByArtist" => {
            albums::get_ordered("albums.artist_name", "asc", parameters.size, parameters.offset, &viewer).await?
        }
        _ => unreachable!("the type was validated"),
    })
}

/// `GetRandomSongsController`: up to `size` random songs of the viewer's, narrowed by `genre`
/// (an exact name, so an unknown one is an empty list) and `fromYear`/`toYear`.
pub async fn get_random_songs(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let size = optional_whole_number(request, "size", 1, Some(500))?.unwrap_or(10) as u64;
    let from_year = whole_number(request, "fromYear")?;
    let to_year = whole_number(request, "toYear")?;
    // `$request->genre`, which a falsy text such as `0` reads as no genre; anything present that
    // isn't text fails the `string` rule.
    let genre_name = match request.input("genre") {
        None => None,
        Some(Input::Text(genre)) if php::truthy(genre) => Some(genre),
        Some(Input::Text(_)) => None,
        Some(_) => return Err(validation_failed().into()),
    };

    let viewer = viewer(user).await?;
    let songs = if genre_name.is_none() && from_year.is_none() && to_year.is_none() {
        songs::get_random(size, &viewer).await?
    } else {
        let genre = match genre_name {
            Some(name) => genres::find_one_by_name(name).await?,
            None => None,
        };
        match (&genre_name, &genre) {
            (Some(_), None) => Vec::new(),
            _ => {
                songs::get_random_in_genre_and_years(size, genre.map(|genre| genre.id), from_year, to_year, &viewer)
                    .await?
            }
        }
    };

    Ok(response::ok(
        &request.format(),
        json!({ "randomSongs": { "song": songs.iter().map(|row| Value::Object(resources::song(row))).collect::<Vec<_>>() } }),
    ))
}

/// `GetSongsByGenreController`: the viewer's songs in the genre whose name contains `genre`.
pub async fn get_songs_by_genre(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let genre = genre_parameter(request)?;
    let count = optional_whole_number(request, "count", 1, Some(500))?.unwrap_or(10) as u64;
    let offset = optional_whole_number(request, "offset", 0, None)?.unwrap_or(0) as u64;

    // `searchByName($request->genre) ?? throw new ModelNotFoundException()`, whose 404 is code 70.
    let genre = genres::search_by_name(genre)
        .await?
        .ok_or_else(|| laravel::abort(404))?;

    let viewer = viewer(user).await?;
    let songs = songs::get_by_genre(Some(genre.id), count, false, &viewer, offset).await?;

    Ok(response::ok(
        &request.format(),
        json!({ "songsByGenre": { "song": songs.iter().map(|row| Value::Object(resources::song(row))).collect::<Vec<_>>() } }),
    ))
}

/// `GetLyricsController`: the lyrics of the song an artist and title name, among the songs the
/// user may see. No song, or no lyrics: an empty `lyrics` element.
pub async fn get_lyrics(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    // `GetLyricsRequest`: `artist` and `title` are nullable strings.
    let parameter = |name: &str| -> laravel::Result<Option<&str>> {
        match request.input(name) {
            None | Some(Input::Null) => Ok(None),
            Some(Input::Text(text)) => Ok(Some(text.as_str())),
            Some(_) => Err(SubsonicError::required_parameter_missing(None).into()),
        }
    };
    let artist = parameter("artist")?;
    let title = parameter("title")?;
    let song = songs::find_one_by_artist_and_title(artist, title, &viewer(user).await?).await?;
    let lyrics = song
        .as_ref()
        .map(|row| php::trim(&row.model.lyrics()).to_owned())
        .unwrap_or_default();

    if song.is_none() || lyrics.is_empty() {
        return Ok(response::ok(&request.format(), json!({ "lyrics": {} })));
    }

    let song = &song.expect("checked above").model;
    Ok(response::ok(
        &request.format(),
        json!({ "lyrics": { "artist": song.artist_name, "title": song.title(), "value": lyrics } }),
    ))
}

/// `GetLyricsBySongIdController`: the song's raw lyrics parsed into structured lyrics, or an
/// empty list when none parse.
pub async fn get_lyrics_by_song_id(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let id = validate_id(request)?;
    let song = songs::get_one(id, &viewer(user).await?).await?;
    let lyrics = ParsedLyrics::from_raw(&song.model.lyrics());

    let structured = if lyrics.lines.is_empty() {
        Vec::new()
    } else {
        vec![structured_lyrics_resource(&song.model, &lyrics)]
    };

    Ok(response::ok(
        &request.format(),
        json!({ "lyricsList": { "structuredLyrics": structured } }),
    ))
}

/// `GetArtistInfoController` and `GetArtistInfo2Controller`, which differ only in the element's
/// name: the artist's entry from the encyclopedia, or an empty element when nothing is known.
pub async fn get_artist_info(request: &SubsonicRequest, user: &User, response_key: &str) -> laravel::Result<Response> {
    let id = validate_id(request)?;
    let mut artist = artists::get_one(id, &viewer(user).await?).await?.model;
    let info = encyclopedia_service::get_artist_information(&mut artist).await?;

    let mut payload = Map::new();
    payload.insert(
        response_key.to_owned(),
        info.map_or_else(
            || json!({}),
            |info| {
                let image = info.image.as_deref().filter(|image| php::truthy(image));
                json!({
                    "biography": php::truthy(&info.bio.summary).then(|| info.bio.summary.clone()),
                    "lastFmUrl": info.url,
                    "smallImageUrl": image,
                    "mediumImageUrl": image,
                    "largeImageUrl": image,
                })
            },
        ),
    );

    Ok(response::ok(&request.format(), Value::Object(payload)))
}

/// `GetAlbumInfoController` and `GetAlbumInfo2Controller`, which share the `albumInfo` element:
/// the album's entry from the encyclopedia, or an empty element when nothing is known.
pub async fn get_album_info(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let id = validate_id(request)?;
    let mut album = albums::get_one(id, &viewer(user).await?).await?.model;
    let info = encyclopedia_service::get_album_information(&mut album).await?;

    let payload = info.map_or_else(
        || json!({}),
        |info| {
            let image = info.cover.as_deref().filter(|cover| php::truthy(cover));
            json!({
                "notes": php::truthy(&info.wiki.summary).then(|| info.wiki.summary.clone()),
                "lastFmUrl": info.url,
                "smallImageUrl": image,
                "mediumImageUrl": image,
                "largeImageUrl": image,
            })
        },
    );

    Ok(response::ok(&request.format(), json!({ "albumInfo": payload })))
}

/// app/Http/Responses/Subsonic/Resources/StructuredLyricsResource.php.
fn structured_lyrics_resource(song: &Song, lyrics: &ParsedLyrics) -> Value {
    json!({
        "displayArtist": song.artist_name,
        "displayTitle": song.title(),
        "lang": "und",
        "offset": lyrics.offset,
        "synced": lyrics.synced,
        "line": lyrics.lines.iter().map(|line| match line.start {
            Some(start) => json!({ "start": start, "value": line.value }),
            None => json!({ "value": line.value }),
        }).collect::<Vec<Value>>(),
    })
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
            Some(Input::Other) => Err(SubsonicError::required_parameter_missing(None).into()),
            Some(Input::Items(items)) => items
                .iter()
                .map(of)
                .collect::<Result<Vec<_>, _>>()
                .map_err(laravel::Error::from),
            // An object's values are the items, as Laravel's `id.*` walks the array's values
            // whatever its keys; a nested one inside fails with code 10.
            Some(Input::Object(fields)) => fields
                .iter()
                .map(|(_, value)| of(value))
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

/// `Search2Controller`: the search through [`SubsonicSearchService`], whose albums render as
/// directory children (`AlbumChildResource`).
pub async fn search2(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let results = search(request, user).await?;

    Ok(response::ok(
        &request.format(),
        json!({
            "searchResult2": {
                "artist": results.artists.iter().map(|row| Value::Object(resources::artist(row))).collect::<Vec<_>>(),
                "album": results.albums.iter().map(|row| Value::Object(resources::album_child(&row.model))).collect::<Vec<_>>(),
                "song": results.songs.iter().map(|row| Value::Object(resources::song(row))).collect::<Vec<_>>(),
            }
        }),
    ))
}

/// `Search3Controller`: the same search, whose albums render as `AlbumID3` with the song count
/// and length over every owner's songs.
pub async fn search3(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let results = search(request, user).await?;
    let albums = albums_with_artists(results.albums).await?;
    let ids: Vec<String> = albums.iter().map(|row| row.model.id.to_string()).collect();
    let totals = albums::get_song_counts_and_lengths(&ids).await?;

    Ok(response::ok(
        &request.format(),
        json!({
            "searchResult3": {
                "artist": results.artists.iter().map(|row| Value::Object(resources::artist(row))).collect::<Vec<_>>(),
                "album": albums
                    .iter()
                    .map(|row| {
                        let (count, length) = totals
                            .get(row.model.id.as_str())
                            .copied()
                            .unwrap_or_default();
                        Value::Object(resources::album(row, count, length))
                    })
                    .collect::<Vec<_>>(),
                "song": results.songs.iter().map(|row| Value::Object(resources::song(row))).collect::<Vec<_>>(),
            }
        }),
    ))
}

/// `SubsonicSearchService`: a blank query (`''`, `""`, or absent) enumerates the library — artists
/// and albums by name, songs by id, which clients like Symfonium rely on to sync — and any other
/// query runs the search engine, whose first `offset + count` matches answer the page after
/// skipping `offset`.
async fn search(request: &SubsonicRequest, user: &User) -> laravel::Result<SearchResults> {
    validate_search_request(request)?;
    let viewer = viewer(user).await?;
    let query = match request.input("query") {
        Some(Input::Text(text)) => text.clone(),
        _ => String::new(),
    };
    let counts = SearchCounts::of(request);

    let browse_all = matches!(query.trim(), "" | "\"\"" | "''");
    let artists = if browse_all {
        artists::get_ordered(
            "artists.name",
            "asc",
            counts.artist_count,
            counts.artist_offset,
            &viewer,
        )
        .await?
    } else {
        artists::search(&query, (counts.artist_offset + counts.artist_count) as usize, &viewer)
            .await?
            .into_iter()
            .skip(counts.artist_offset as usize)
            .collect::<Vec<_>>()
    };
    // The controller's `loadCount('albums')`: every album of the artist's own, however many the
    // viewer may see — not `getArtists`' count, which includes appearances and is access-scoped.
    let artist_ids: Vec<String> = artists.iter().map(|row| row.model.id.to_string()).collect();
    let own_albums = artists::count_own_albums(&artist_ids).await?;
    let artists = artists
        .into_iter()
        .map(|mut row| {
            row.albums_count = own_albums.get(row.model.id.as_str()).copied().unwrap_or(0);
            row
        })
        .collect();

    let albums = if browse_all {
        albums::get_ordered("albums.name", "asc", counts.album_count, counts.album_offset, &viewer).await?
    } else {
        albums::search(&query, (counts.album_offset + counts.album_count) as usize, &viewer)
            .await?
            .into_iter()
            .skip(counts.album_offset as usize)
            .collect::<Vec<_>>()
    };

    let songs = if browse_all {
        songs::get_ordered_by_id(counts.song_count, counts.song_offset, &viewer).await?
    } else {
        songs::search(&query, counts.song_offset + counts.song_count, &viewer)
            .await?
            .into_iter()
            .skip(counts.song_offset as usize)
            .collect::<Vec<_>>()
    };

    Ok(SearchResults { artists, albums, songs })
}

/// One search's artists, albums and songs.
struct SearchResults {
    artists: Vec<InUserContext<Artist>>,
    albums: Vec<InUserContext<Album>>,
    songs: Vec<songs::SongRow>,
}

/// `Search3Request`'s counts and offsets as its controller reads them with `integer()`, which
/// validation has already made whole numbers of at least 0 (at most 500 for a count).
struct SearchCounts {
    artist_count: u64,
    artist_offset: u64,
    album_count: u64,
    album_offset: u64,
    song_count: u64,
    song_offset: u64,
}

impl SearchCounts {
    fn of(request: &SubsonicRequest) -> Self {
        Self {
            artist_count: count(request, "artistCount", 20),
            artist_offset: count(request, "artistOffset", 0),
            album_count: count(request, "albumCount", 20),
            album_offset: count(request, "albumOffset", 0),
            song_count: count(request, "songCount", 20),
            song_offset: count(request, "songOffset", 0),
        }
    }
}

/// `$request->integer($name, $default)`.
fn count(request: &SubsonicRequest, name: &str, default: u64) -> u64 {
    let number = match request.input(name) {
        Some(Input::Text(text)) => php::intval(text),
        #[allow(clippy::cast_possible_truncation, reason = "PHP's (int) of a float")]
        Some(Input::Number(number)) => number
            .as_i64()
            .unwrap_or_else(|| number.as_f64().unwrap_or_default() as i64),
        _ => return default,
    };

    u64::try_from(number).unwrap_or_default()
}

/// `Search3Request`'s rules, which `Search2Request` inherits: `query` is nullable text, and the
/// counts and offsets are numbers — whole ones within an integer's range, a count at most 500,
/// everything at least 0. A parameter that is absent passes; one that is present but empty or
/// non-numeric fails, as does a query that isn't text.
fn validate_search_request(request: &SubsonicRequest) -> laravel::Result<()> {
    let number = |name: &str, count: bool| match request.input(name) {
        None => true,
        Some(Input::Text(text)) => {
            is_numeric(text)
                && is_int_text(text)
                && text
                    .trim()
                    .parse::<f64>()
                    .is_ok_and(|value| value >= 0.0 && (!count || value <= 500.0))
        }
        Some(Input::Number(number)) => {
            let value = number.as_f64().unwrap_or_default();
            value.fract() == 0.0 && value >= 0.0 && (!count || value <= 500.0) && value < 9.223_372_036_854_776e18
        }
        Some(_) => false,
    };
    let query = matches!(request.input("query"), None | Some(Input::Null) | Some(Input::Text(_)));

    if query
        && number("artistCount", true)
        && number("artistOffset", false)
        && number("albumCount", true)
        && number("albumOffset", false)
        && number("songCount", true)
        && number("songOffset", false)
    {
        Ok(())
    } else {
        Err(SubsonicError::required_parameter_missing(None).into())
    }
}

/// `GetPlaylistsController`: the playlists the user may open, each with the count and total length
/// of its playables (`loadCount` and `loadSum`), which a smart playlist's rules answer instead.
pub async fn get_playlists(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let viewer = viewer(user).await?;
    let playlists = playlists::get_all_accessible_by_user(&viewer).await?;

    let ids: Vec<String> = playlists.iter().map(|playlist| playlist.id.to_string()).collect();
    let totals = playlists::get_playable_counts_and_lengths(&ids).await?;
    let owners = playlists::get_owner_emails(&ids).await?;

    let mut listed = Vec::with_capacity(playlists.len());
    for playlist in &playlists {
        // `$this->songRepository->getSmartPlaylistStats($playlist, $user)` replaces the loaded
        // count and length of a smart playlist.
        let (count, length) = if playlist.is_smart() {
            let stats = songs::get_smart_playlist_stats(playlist, &viewer).await?;
            #[allow(clippy::cast_possible_wrap, reason = "a song count")]
            (stats.count as i64, stats.length)
        } else {
            totals.get(playlist.id.as_str()).copied().unwrap_or_default()
        };
        // `$playlist->owner->email`: the `playlist_user` row with the `owner` role.
        let owner = owners
            .get(playlist.id.as_str())
            .ok_or_else(|| laravel::Error::msg("Playlist has no owner"))?;
        listed.push(Value::Object(resources::playlist(playlist, owner, count, length)));
    }

    Ok(response::ok(
        &request.format(),
        json!({ "playlists": { "playlist": listed } }),
    ))
}

/// `GetPlaylistController`: the playlist with the songs of it the user can see, as entries.
pub async fn get_playlist(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let id = validate_id(request)?;
    let viewer = viewer(user).await?;
    let Some(playlist) = Playlist::find(UuidKey::new(id.to_owned())).await? else {
        return Err(SubsonicError::data_not_found(None).into());
    };
    user.authorize(PlaylistPolicy::access, &playlist).await?;

    // `$playlist->setAttribute('playables_count', ..)`: the songs the user sees answer the count
    // and the length, and the entries follow them.
    let songs = songs::get_by_playlist(&playlist, &viewer).await?;
    #[allow(clippy::cast_possible_wrap, reason = "a song count")]
    let count = songs.len() as i64;
    let total_length: f64 = songs.iter().map(|row| row.song.model.length).sum();

    let owner = playlist_service::owner_of(&playlist).await?;
    let mut payload = resources::playlist(&playlist, &owner.email, count, total_length);
    payload.insert(
        "entry".into(),
        songs
            .iter()
            .map(|row| Value::Object(resources::song(&row.song)))
            .collect(),
    );

    Ok(response::ok(&request.format(), json!({ "playlist": payload })))
}

/// `CreatePlaylistController`: a new playlist of `name` holding `songId`, or, with a truthy
/// `playlistId`, the replacement of that playlist's songs.
pub async fn create_playlist(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    // `CreatePlaylistRequest`: `playlistId` is a sometimes string (a present `null` fails it),
    // `name` a string that's required while `playlistId` fails `required`, and `songId` an array
    // of ids every one of which the user may access.
    let playlist_id = match request.input("playlistId") {
        None => None,
        Some(Input::Text(id)) => Some(id.as_str()),
        Some(_) => return Err(SubsonicError::required_parameter_missing(None).into()),
    };
    let name = match request.input("name") {
        Some(Input::Text(name)) => Some(name),
        // The `string` rule fails a `null` (the field isn't `nullable`); without `playlistId`,
        // `requiredWithout` fails a missing one first. With one, PHP's typed `PlaylistCreateData`
        // takes `name: null` as PHP's TypeError, a 500.
        None if playlist_id.is_some() => None,
        _ => return Err(SubsonicError::required_parameter_missing(None).into()),
    };
    let song_values = wrapped_input(request, "songId")?;
    let viewer = viewer(user).await?;
    let (expected, bound) = queue_service::where_in(&song_values)?;
    if expected > 0 && songs::count_accessible_by_bound_ids(&bound, &viewer).await? != expected as u64 {
        return Err(SubsonicError::required_parameter_missing(None).into());
    }
    let song_ids: Vec<String> = song_values.iter().map(php_text).collect();

    let playlist = match playlist_id.filter(|id| php::truthy(id)) {
        // `replaceSongsInPlaylist`: the user's own, and never a smart one's.
        Some(id) => {
            let Some(playlist) = Playlist::find(UuidKey::new(id.to_owned())).await? else {
                return Err(SubsonicError::data_not_found(None).into());
            };
            user.authorize(PlaylistPolicy::own, &playlist).await?;
            if playlist.is_smart() {
                return Err(playlist_service::OperationNotApplicableForSmartPlaylist.into());
            }

            // `getMany($songIds, preserveOrder: true, scopedUser: $user)`: the ones the user may
            // see, in the order given.
            let accessible: Vec<String> = songs::get_many(&song_ids, true, &viewer)
                .await?
                .iter()
                .map(|row| row.model.id.to_string())
                .collect();
            playlist_service::replace_playables_in_playlist(&playlist, &accessible, user).await?;
            playlist
        }
        None => {
            // `PlaylistCreateData::make(name: null)` is PHP's TypeError, a 500: a falsy
            // `playlistId` (`0`) still skips the `requiredWithout` check.
            let data = playlist_service::PlaylistCreateData {
                name: name
                    .ok_or_else(|| {
                        laravel::Error::msg(
                            "PlaylistCreateData::make(): Argument #1 ($name) must be of type string, null given",
                        )
                    })?
                    .to_owned(),
                playable_ids: song_ids,
                ..Default::default()
            };
            playlist_service::create_playlist(data, user).await?
        }
    };

    // `loadCount('playables')->loadSum('playables', 'length')`, then the songs the user sees.
    let id = playlist.id.to_string();
    let (count, length) = playlists::get_playable_counts_and_lengths(std::slice::from_ref(&id))
        .await?
        .get(&id)
        .copied()
        .unwrap_or_default();
    let owner = playlist_service::owner_of(&playlist).await?;
    let songs = songs::get_by_playlist(&playlist, &viewer).await?;

    let mut payload = resources::playlist(&playlist, &owner.email, count, length);
    payload.insert(
        "entry".into(),
        songs
            .iter()
            .map(|row| Value::Object(resources::song(&row.song)))
            .collect(),
    );

    Ok(response::ok(&request.format(), json!({ "playlist": payload })))
}

/// `UpdatePlaylistController`: renames and annotates for the owner only, and adds songs by id and
/// removes them by their index in the user's view of the playlist, which a smart playlist refuses.
pub async fn update_playlist(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    // `UpdatePlaylistRequest`: `playlistId` a required string, `name` and `comment` nullable
    // strings, `songIdToAdd` an array of strings, and `songIndexToRemove` an array of whole
    // numbers from 0.
    let Some(playlist_id) = request.string("playlistId") else {
        return Err(SubsonicError::required_parameter_missing(None).into());
    };
    let name = optional_text(request, "name")?;
    let comment = optional_text(request, "comment")?;
    let ids_to_add = text_items(request, "songIdToAdd")?;
    let indexes = index_items(request, "songIndexToRemove")?;

    let Some(mut playlist) = Playlist::find(UuidKey::new(playlist_id.to_owned())).await? else {
        return Err(SubsonicError::data_not_found(None).into());
    };
    user.authorize(PlaylistPolicy::collaborate, &playlist).await?;

    // `getChanges()`, which only the owner may apply.
    if name.is_some() || comment.is_some() {
        user.authorize(PlaylistPolicy::own, &playlist).await?;
        playlist_service::patch_details(
            &mut playlist,
            playlist_service::PlaylistDetails {
                name: name.map(str::to_owned),
                description: comment.map(str::to_owned),
            },
        )
        .await?;
    }

    // The content of a smart playlist comes from its rules (code 0), even when the details changed.
    if (!ids_to_add.is_empty() || !indexes.is_empty()) && playlist.is_smart() {
        return Err(playlist_service::OperationNotApplicableForSmartPlaylist.into());
    }

    if !ids_to_add.is_empty() {
        // `getMany($request->songIdToAdd)`: the authenticated user's view answers which of them
        // exist, and the service adds those it doesn't hold yet.
        let viewer = viewer(user).await?;
        let ids: Vec<String> = songs::get_many(&ids_to_add, false, &viewer)
            .await?
            .iter()
            .map(|row| row.model.id.to_string())
            .collect();
        playlist_service::add_playables_to_playlist(&playlist, &ids, user).await?;
    }

    if !indexes.is_empty() {
        // The indexes count the songs the user sees, and out-of-range ones drop out.
        let viewer = viewer(user).await?;
        let songs = songs::get_by_playlist(&playlist, &viewer).await?;
        let to_remove: Vec<db::Value<'static>> = indexes
            .iter()
            .filter_map(|index| songs.get(*index))
            .map(|row| db::Value::Text(Some(row.song.model.id.to_string().into())))
            .collect();
        playlist_service::remove_playables_from_playlist(&playlist, &to_remove).await?;
    }

    Ok(response::ok(&request.format(), json!({})))
}

/// `DeletePlaylistController`: deletes the playlist the user owns.
pub async fn delete_playlist(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let id = validate_id(request)?;
    let Some(playlist) = Playlist::find(UuidKey::new(id.to_owned())).await? else {
        return Err(SubsonicError::data_not_found(None).into());
    };
    user.authorize(PlaylistPolicy::delete, &playlist).await?;

    playlist_service::delete_playlist(playlist).await?;

    Ok(response::ok(&request.format(), json!({})))
}

/// `Arr::wrap($request->input($name))` as JSON values, as the accessibility rule reads them: a
/// scalar wraps alone, a list of texts and nulls stays, and a JSON body's flat list of scalars
/// keeps its types (`id IN (1, true)` matches nothing and fails the count). Anything nested fails
/// reading the ids out (PHP's `Array to string conversion`, a 500).
fn wrapped_input(request: &SubsonicRequest, name: &str) -> laravel::Result<Vec<Value>> {
    match request.input(name) {
        None | Some(Input::Null) => Ok(vec![]),
        Some(Input::Text(text)) => Ok(vec![json!(text)]),
        Some(Input::List(items)) => Ok(items
            .iter()
            .map(|item| item.as_deref().map_or(Value::Null, |text| json!(text)))
            .collect()),
        // A JSON body's object is PHP's associative array: its values are the list items, so a
        // nested value fails the same way a nested item does.
        Some(Input::Object(fields)) => fields
            .iter()
            .map(|(_, item)| match item {
                Input::Text(text) => Ok(json!(text)),
                Input::Null => Ok(Value::Null),
                Input::Number(number) => Ok(json!(number)),
                Input::Bool(flag) => Ok(json!(flag)),
                Input::List(_) | Input::Items(_) | Input::Object(_) | Input::Other => {
                    Err(laravel::Error::msg("Array to string conversion"))
                }
            })
            .collect(),
        Some(Input::Items(items)) => items
            .iter()
            .map(|item| match item {
                Input::Text(text) => Ok(json!(text)),
                Input::Null => Ok(Value::Null),
                Input::Number(number) => Ok(json!(number)),
                Input::Bool(flag) => Ok(json!(flag)),
                Input::List(_) | Input::Items(_) | Input::Object(_) | Input::Other => {
                    Err(laravel::Error::msg("Array to string conversion"))
                }
            })
            .collect(),
        Some(Input::Number(number)) => Ok(vec![json!(number)]),
        Some(Input::Bool(flag)) => Ok(vec![json!(flag)]),
        Some(Input::Other) => Err(laravel::Error::msg("Array to string conversion")),
    }
}

/// The wrapped texts of a parameter whose items must be strings (`songIdToAdd`): a `null` item
/// fails the rule, and so does anything that isn't a scalar.
fn text_items(request: &SubsonicRequest, name: &str) -> laravel::Result<Vec<String>> {
    match request.input(name) {
        None | Some(Input::Null) => Ok(vec![]),
        Some(Input::Text(text)) => Ok(vec![text.clone()]),
        Some(Input::List(items)) => items
            .iter()
            .map(|item| {
                item.clone()
                    .ok_or_else(|| SubsonicError::required_parameter_missing(None).into())
            })
            .collect(),
        // The `string` rule fails a JSON number or boolean item as it fails a `null` one.
        Some(Input::Items(items)) => items
            .iter()
            .map(|item| match item {
                Input::Text(text) => Ok(text.clone()),
                _ => Err(SubsonicError::required_parameter_missing(None).into()),
            })
            .collect(),
        Some(_) => Err(SubsonicError::required_parameter_missing(None).into()),
    }
}

/// The wrapped whole numbers of `songIndexToRemove`, each `numeric`, `integer` and at least 0,
/// then PHP's `intval`.
fn index_items(request: &SubsonicRequest, name: &str) -> laravel::Result<Vec<usize>> {
    let index = |value: &Input| -> laravel::Result<usize> {
        let valid = match value {
            Input::Text(text) => {
                is_numeric(text) && is_int_text(text) && text.trim().parse::<i64>().is_ok_and(|value| value >= 0)
            }
            Input::Number(number) => number.as_i64().is_some_and(|value| value >= 0),
            _ => false,
        };
        let number = match value {
            Input::Text(text) => php::intval(text),
            Input::Number(number) => number.as_i64().unwrap_or_default(),
            _ => 0,
        };
        if !valid {
            return Err(SubsonicError::required_parameter_missing(None).into());
        }
        usize::try_from(number).map_err(|_| SubsonicError::required_parameter_missing(None).into())
    };

    match request.input(name) {
        None | Some(Input::Null) => Ok(vec![]),
        Some(Input::Text(text)) => Ok(vec![index(&Input::Text(text.clone()))?]),
        Some(Input::Number(number)) => Ok(vec![index(&Input::Number(number.clone()))?]),
        Some(Input::List(items)) => items
            .iter()
            .map(|item| index(&item.clone().map_or(Input::Null, Input::Text)))
            .collect(),
        Some(Input::Items(items)) => items.iter().map(index).collect(),
        Some(_) => Err(SubsonicError::required_parameter_missing(None).into()),
    }
}

/// A nullable text parameter (`name`, `comment`): `None` when absent or `null`, the rule's
/// failure for anything that isn't a scalar.
fn optional_text<'a>(request: &'a SubsonicRequest, name: &str) -> laravel::Result<Option<&'a str>> {
    match request.input(name) {
        None | Some(Input::Null) => Ok(None),
        Some(Input::Text(text)) => Ok(Some(text)),
        Some(_) => Err(SubsonicError::required_parameter_missing(None).into()),
    }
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

/// `GetAlbumList2Request::SUPPORTED_TYPES`, which v1's `GetAlbumListRequest` inherits.
const ALBUM_LIST_TYPES: [&str; 10] = [
    "newest",
    "frequent",
    "random",
    "starred",
    "recent",
    "highest",
    "byYear",
    "byGenre",
    "alphabeticalByName",
    "alphabeticalByArtist",
];

/// The validated parameters of `getAlbumList` and `getAlbumList2`.
struct AlbumListParameters<'a> {
    list_type: &'a str,
    size: u64,
    offset: u64,
    from_year: Option<i64>,
    to_year: Option<i64>,
    genre: Option<&'a str>,
}

/// `GetAlbumList2Request`'s rules, which v1's `GetAlbumListRequest` inherits: `type` is required
/// text naming a supported type; `size` and `offset` are optional whole numbers; `fromYear` and
/// `toYear` are required for `byYear` and whole numbers whenever they are present; and `genre` is
/// required for `byGenre` and text whenever it is present.
fn album_list_parameters(request: &SubsonicRequest) -> laravel::Result<AlbumListParameters<'_>> {
    let Some(Input::Text(list_type)) = request.input("type") else {
        return Err(validation_failed().into());
    };
    if !ALBUM_LIST_TYPES.contains(&list_type.as_str()) {
        return Err(validation_failed().into());
    }

    let size = optional_whole_number(request, "size", 1, Some(500))?.unwrap_or(10) as u64;
    let offset = optional_whole_number(request, "offset", 0, None)?.unwrap_or(0) as u64;

    let mut years: [Option<i64>; 2] = [None, None];
    for (index, name) in ["fromYear", "toYear"].into_iter().enumerate() {
        years[index] = match request.input(name) {
            None => None,
            Some(input) => {
                // An empty value fails `required_if:type,byYear` when that type asks for it and
                // `numeric` otherwise; both answer the same error.
                if !filled(input) || !numeric(input) || !integer(input) {
                    return Err(validation_failed().into());
                }
                Some(integer_value(input))
            }
        };
    }
    let [from_year, to_year] = years;
    // `required_if:type,byYear`: a missing or empty year fails when the type asks for one.
    if list_type == "byYear" && (from_year.is_none() || to_year.is_none()) {
        return Err(validation_failed().into());
    }

    let genre = match request.input("genre") {
        None => None,
        Some(Input::Text(genre)) => Some(genre.as_str()),
        Some(_) => return Err(validation_failed().into()),
    };
    if list_type == "byGenre" && genre.is_none() {
        return Err(validation_failed().into());
    }

    Ok(AlbumListParameters {
        list_type,
        size,
        offset,
        from_year,
        to_year,
        genre,
    })
}

/// `GetSongsByGenreRequest`: `genre` is a required string.
fn genre_parameter(request: &SubsonicRequest) -> laravel::Result<&str> {
    match request.input("genre") {
        Some(Input::Text(genre)) => Ok(genre),
        _ => Err(validation_failed().into()),
    }
}

/// An optional parameter with Laravel's `numeric|integer|min|max` rules: its value, or `None` when
/// the key is absent. A present value outside the bounds fails, as Laravel's `min`/`max` do.
fn optional_whole_number(
    request: &SubsonicRequest,
    name: &str,
    min: i64,
    max: Option<i64>,
) -> laravel::Result<Option<i64>> {
    match whole_number(request, name)? {
        Some(value) if value >= min && max.is_none_or(|max| value <= max) => Ok(Some(value)),
        Some(_) => Err(validation_failed().into()),
        None => Ok(None),
    }
}

/// A parameter whose value must be a whole number whenever it is present (`numeric|integer`):
/// its value, or `None` when the key is absent. Laravel's rules run on a present value however
/// empty it is, so a present null fails.
fn whole_number(request: &SubsonicRequest, name: &str) -> laravel::Result<Option<i64>> {
    match request.input(name) {
        None => Ok(None),
        Some(input) if numeric(input) && integer(input) => Ok(Some(integer_value(input))),
        Some(_) => Err(validation_failed().into()),
    }
}

/// The Subsonic error every failing Laravel rule renders as under `rest/*`:
/// `SubsonicAwareErrorRenderer`'s `ValidationException` mapping.
fn validation_failed() -> SubsonicError {
    SubsonicError::required_parameter_missing(None)
}

/// Laravel's `numeric`: PHP's `is_numeric`, so a bool, null or a list fails.
fn numeric(input: &Input) -> bool {
    match input {
        Input::Text(text) => is_numeric(text),
        Input::Number(_) => true,
        _ => false,
    }
}

/// Laravel's `integer`: `filter_var($value, FILTER_VALIDATE_INT)`, which a whole number passes —
/// a JSON `true` as 1 — while a fractional number, `false` and a text with a leading zero fail.
fn integer(input: &Input) -> bool {
    match input {
        Input::Text(text) => is_int_text(text),
        Input::Number(number) => match number.as_i64() {
            Some(_) => true,
            None => number
                .as_f64()
                .is_some_and(|float| float.fract() == 0.0 && float.abs() <= i64::MAX as f64),
        },
        Input::Bool(true) => true,
        _ => false,
    }
}

/// `(int) $value`, for a value the rules above let through.
fn integer_value(input: &Input) -> i64 {
    match input {
        Input::Text(text) => php::intval(text),
        Input::Number(number) => number
            .as_i64()
            .unwrap_or_else(|| number.as_f64().unwrap_or_default() as i64),
        Input::Bool(value) => i64::from(*value),
        _ => 0,
    }
}

/// Laravel's `filled`: the value is present and not blank, so not null and not an empty list
/// (texts arrive trimmed, and an empty one arrives as `Input::Null`).
fn filled(input: &Input) -> bool {
    match input {
        Input::Null => false,
        Input::List(items) => !items.is_empty(),
        _ => true,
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
        Some(Input::Items(items)) => i64::from(!items.is_empty()),
        Some(Input::Object(_) | Input::Other) => 1,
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

/// app/Http/Responses/Subsonic/Resources/RadioStationResource.php. `homePageUrl` is nullable, so
/// stripNulls drops it from a station without one.
fn radio_station_resource(station: &RadioStation) -> serde_json::Value {
    json!({
        "id": station.id.as_str(),
        "name": station.name,
        "streamUrl": station.url,
        "homePageUrl": station.homepage_url,
    })
}

/// `GetInternetRadioStationsController`: the stations the user may listen to.
pub async fn get_internet_radio_stations(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let viewer = Viewer::new(user, license::edition().await?).await?;
    let stations = radio_stations::get_all_for_user(&viewer).await?;

    let list: Vec<serde_json::Value> = stations
        .iter()
        .map(|station| radio_station_resource(&station.model))
        .collect();

    Ok(response::ok(
        &request.format(),
        json!({ "internetRadioStations": { "internetRadioStation": list } }),
    ))
}

/// `CreateInternetRadioStationController`: the user's new station, private and without a logo or
/// description, answering ok. The controller authorizes nothing, as PHP's doesn't.
pub async fn create_internet_radio_station(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let url = stream_url(request).await?;
    let name = required_string(request, "name")?.to_owned();
    let homepage_url = homepage_url(request)?;

    radio_service::create_radio_station(
        radio_service::RadioStationCreateData {
            url,
            name,
            description: String::new(),
            logo: None,
            is_public: false,
            homepage_url: match homepage_url {
                HomepageUrl::Sent(url) => Some(url),
                HomepageUrl::Keep => None,
            },
        },
        user,
    )
    .await?;

    Ok(response::ok(&request.format(), json!({})))
}

/// `UpdateInternetRadioStationController`: the station `id` names, which the user may update. The
/// request's `homepageUrl` replaces the station's only when the request sends one.
pub async fn update_internet_radio_station(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let id = required_string(request, "id")?.to_owned();
    let url = stream_url(request).await?;
    let name = required_string(request, "name")?.to_owned();
    let homepage_url = homepage_url(request)?;

    let viewer = Viewer::new(user, license::edition().await?).await?;
    let mut found = radio_stations::find_one_with_user_context(&id, &viewer, true).await?;
    let station = &mut found.model;

    if !RadioStationPolicy::update(user, station).await? {
        return Err(laravel::abort(403));
    }

    let data = radio_service::RadioStationUpdateData {
        name,
        url,
        // `$station->description ?? ''`.
        description: station.description.clone().unwrap_or_default(),
        // The station's own logo, which `store_optional_image` keeps: a stored file name is
        // no image data.
        logo: station.logo.clone(),
        is_public: station.is_public,
        homepage_url: match homepage_url {
            HomepageUrl::Sent(url) => Some(url),
            HomepageUrl::Keep => station.homepage_url.clone(),
        },
    };
    radio_service::update_radio_station(station, data).await?;

    Ok(response::ok(&request.format(), json!({})))
}

/// `DeleteInternetRadioStationController`: the station `id` names, which the user may delete.
pub async fn delete_internet_radio_station(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let id = required_string(request, "id")?.to_owned();

    let viewer = Viewer::new(user, license::edition().await?).await?;
    let found = radio_stations::find_one_with_user_context(&id, &viewer, true).await?;

    if !RadioStationPolicy::delete(user, &found.model).await? {
        return Err(laravel::abort(403));
    }

    radio_service::delete_radio_station(found.model).await?;

    Ok(response::ok(&request.format(), json!({})))
}

/// A required string parameter (`IdRequest`, and the form requests' `name`): `required|string`, so
/// any failure — missing, empty, a list, a number — is code 10.
fn required_string<'a>(request: &'a SubsonicRequest, name: &str) -> laravel::Result<&'a str> {
    request
        .string(name)
        .ok_or_else(|| SubsonicError::required_parameter_missing(None).into())
}

/// The form requests' `streamUrl`: `bail|required|url|SafeUrl|HasAudioContentType`. Every failure
/// is PHP's `ValidationException`, code 10 under `rest/*`.
async fn stream_url(request: &SubsonicRequest) -> laravel::Result<String> {
    let url = required_string(request, "streamUrl")?.to_owned();

    if !is_url(&url) || !SafeUrl::passes(&url).await? {
        return Err(SubsonicError::required_parameter_missing(None).into());
    }

    let audio = AudioStreamUrl {
        stream_url: url.clone(),
    };
    match audio.validate().await {
        Ok(()) => Ok(url),
        Err(ValidationError::Failed(error)) => Err(error),
        Err(_) => Err(SubsonicError::required_parameter_missing(None).into()),
    }
}

/// `HasAudioContentType` on the request's `streamUrl`, which `url` and `SafeUrl` already passed
/// (`bail`, so it never runs on a rejected URL).
#[derive(Validate)]
struct AudioStreamUrl {
    #[validate(HasAudioContentType)]
    stream_url: String,
}

/// The form requests' `homepageUrl`: `nullable|string`. The request sending one replaces the
/// station's; a missing, null (an empty) one keeps it, as PHP's `??` reads it.
fn homepage_url(request: &SubsonicRequest) -> laravel::Result<HomepageUrl> {
    match request.input("homepageUrl") {
        None | Some(Input::Null) => Ok(HomepageUrl::Keep),
        Some(Input::Text(url)) => Ok(HomepageUrl::Sent(url.clone())),
        _ => Err(SubsonicError::required_parameter_missing(None).into()),
    }
}

enum HomepageUrl {
    Sent(String),
    Keep,
}

/// `filter_var($value, FILTER_VALIDATE_BOOLEAN)`: `1`, `true`, `on` and `yes` (trimmed, in any
/// case) are true; anything else, an array included, is false.
fn filter_validate_boolean(input: &Input) -> bool {
    match input {
        Input::Text(text) => matches!(php::trim(text).to_lowercase().as_str(), "1" | "true" | "on" | "yes"),
        Input::Number(number) => number.as_f64() == Some(1.0),
        Input::Bool(value) => *value,
        Input::Null | Input::List(_) | Input::Items(_) | Input::Object(_) | Input::Other => false,
    }
}

/// `ScrobbleController`: a finished listen (`submission` defaults to true) or, with `submission`
/// false, only now playing.
pub async fn scrobble(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let ids = scrobble_ids(request)?;
    // `filter_var(input('submission', true), FILTER_VALIDATE_BOOL)`: a missing one is true.
    let submission = request.input("submission").is_none_or(filter_validate_boolean);
    let timestamp = scrobble_timestamp(request)?;

    // `SongRepository::getMany($request->id, scopedUser: $user)`, without `preserveOrder`.
    let viewer = Viewer::new(user, license::edition().await?).await?;
    let rows = songs::get_many(&ids, false, &viewer).await?;

    if !submission {
        // `$songs->each(fn (Song $song) => event(new PlaybackStarted($song, $user)))`. PHP's
        // UpdateNowPlaying listener is registered twice for the event (explicitly, and again by
        // event discovery), so PHP tells the scrobblers twice; Rust's one listener tells them once
        // (approved, 2026-12-03).
        for row in &rows {
            PlaybackStarted {
                song: row.model.clone(),
                user: user.clone(),
            }
            .dispatch()
            .await?;
        }

        return Ok(response::ok(&request.format(), json!({})));
    }

    let scrobbles = scrobble_service::has_connected_scrobbler(user);
    for row in &rows {
        interaction_service::increase_play_count(&row.model, user).await?;

        if scrobbles && row.model.is_scrobbleable().await? {
            crate::jobs::dispatch(Scrobble {
                user_id: user.id,
                song_id: row.model.id.clone(),
                timestamp,
            })
            .await?;
        }
    }

    Ok(response::ok(&request.format(), json!({})))
}

/// ScrobbleRequest: `id` is `Arr::wrap`'d, then `required|array|min:1` with `id.*` string. A nested
/// array, a number, `true`, or a list holding a blank item fails into code 10.
fn scrobble_ids(request: &SubsonicRequest) -> laravel::Result<Vec<String>> {
    let missing = || SubsonicError::required_parameter_missing(None);
    let items: Vec<Option<String>> = match request.input("id") {
        // `Arr::wrap`: a string wraps; a number or `true` wraps but fails `id.*` string; `null`
        // and `false` wrap into an empty list, which `required` fails.
        Some(Input::Text(text)) => vec![Some(text.clone())],
        Some(Input::Number(_) | Input::Bool(true) | Input::Other) => return Err(missing().into()),
        Some(Input::Bool(false) | Input::Null) => Vec::new(),
        Some(Input::List(items)) => items.clone(),
        // A JSON body's flat list of scalars fails like the object's values do: a number or
        // boolean item fails `id.*` string, and a `null` item is PHP's missing one.
        Some(Input::Items(items)) => items
            .iter()
            .map(|item| match item {
                Input::Text(text) => Some(text.clone()),
                _ => None,
            })
            .collect(),
        Some(Input::Object(fields)) => fields
            .iter()
            .map(|(_, value)| match value {
                Input::Text(text) => Some(text.clone()),
                _ => None,
            })
            .collect(),
        None => return Err(missing().into()),
    };

    if items.is_empty() || items.iter().any(|item| item.is_none()) {
        return Err(missing().into());
    }

    Ok(items.into_iter().flatten().collect())
}

/// ScrobbleRequest's `time`: `sometimes|numeric|integer`. The controller reads PHP's truthiness of
/// the raw input (`"0"` is false, `" 0"` and `"00"` are true) and its `(int)`, divided by 1000;
/// without it, or when it is falsy, now.
fn scrobble_timestamp(request: &SubsonicRequest) -> laravel::Result<i64> {
    let missing = || SubsonicError::required_parameter_missing(None);
    let given = match request.input("time") {
        None => return Ok(laravel::now().timestamp().as_second()),
        Some(Input::Text(text)) => {
            if !(is_numeric(text) && is_int_text(text)) {
                return Err(missing().into());
            }
            (php::truthy(text), php::intval(text))
        }
        // `FILTER_VALIDATE_INT` refuses a JSON float, as PHP's rule does.
        Some(Input::Number(number)) => match number.as_i64() {
            Some(value) => (value != 0, value),
            None => return Err(missing().into()),
        },
        Some(_) => return Err(missing().into()),
    };

    Ok(match given {
        (true, value) => value / 1000,
        (false, _) => laravel::now().timestamp().as_second(),
    })
}

/// `GetPlayQueueController`: the user's saved queue, or nothing when they have none saved.
pub async fn get_play_queue(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let viewer = Viewer::new(user, license::edition().await?).await?;
    let state = queue_service::get_queue_state(user, &viewer).await?;

    if state.songs.is_empty() && state.current_song.is_none() {
        return Ok(response::ok(&request.format(), json!({})));
    }

    // `PlayQueueResource::toArray`, its keys in its order: `current` falls back to the first entry
    // and `changedBy` to `koel`.
    let mut queue = Map::new();
    queue.insert("username".into(), json!(user.email));
    queue.insert(
        "changed".into(),
        state
            .changed_at
            .map_or_else(|| json!(""), |time| resources::iso8601(Some(time))),
    );
    queue.insert(
        "changedBy".into(),
        json!(
            state
                .changed_by
                .as_deref()
                .filter(|name| php::truthy(name))
                .unwrap_or("koel")
        ),
    );
    queue.insert(
        "current".into(),
        match state.current_song.as_ref().map(|row| row.model.id.clone()) {
            Some(id) => json!(id),
            None => state
                .songs
                .first()
                .map(|row| json!(row.model.id.clone()))
                .unwrap_or(Value::Null),
        },
    );
    queue.insert("position".into(), json!(state.playback_position * 1000));
    if !state.songs.is_empty() {
        queue.insert("entry".into(), state.songs.iter().map(resources::song).collect());
    }

    Ok(response::ok(
        &request.format(),
        json!({ "playQueue": Value::Object(queue) }),
    ))
}

/// `SavePlayQueueController`.
pub async fn save_play_queue(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let (ids, current, position, client) = save_play_queue_input(request)?;
    let viewer = Viewer::new(user, license::edition().await?).await?;

    // `$request->current ? SongRepository::findOne(..) : null`, PHP's truthiness so `"0"` skips the
    // lookup; a song the user can't see is no current song, not an error.
    let current_song = match current.filter(|id| php::truthy(id)) {
        Some(id) => songs::find_one(&id, &viewer).await?,
        None => None,
    };

    // `intdiv($request->position, 1000)`.
    queue_service::save_play_queue(
        user,
        ids,
        current_song.as_ref().map(|row| &row.model),
        position / 1000,
        client,
    )
    .await?;

    Ok(response::ok(&request.format(), json!({})))
}

/// SavePlayQueueRequest: `id` is `asStringList(input('id', []))` — a text wraps, an array stays as
/// it is (an object's keys included), anything else is an empty list — then `id` `array` with
/// `id.*` string, `current` nullable string, `position` nullable `numeric|integer|min:0` read as
/// `(int) (.. ?? 0)`, and `c` nullable string of at most 255 characters. A failing rule is code 10.
fn save_play_queue_input(request: &SubsonicRequest) -> laravel::Result<(Value, Option<String>, i64, Option<String>)> {
    let missing = || SubsonicError::required_parameter_missing(None);

    let ids = match request.input("id") {
        // Anything `asStringList` makes an empty list of.
        None | Some(Input::Null | Input::Number(_) | Input::Bool(_)) => json!([]),
        Some(Input::Text(text)) => json!([text]),
        Some(Input::List(items)) => {
            if items.iter().any(|item| item.is_none()) {
                return Err(missing().into());
            }
            Value::Array(items.iter().flatten().map(|item| json!(item)).collect())
        }
        // A JSON body's flat list of scalars: any item that isn't a string fails `id.*` string.
        Some(Input::Items(items)) => {
            let texts: Vec<_> = items
                .iter()
                .filter_map(|item| match item {
                    Input::Text(text) => Some(json!(text)),
                    _ => None,
                })
                .collect();
            if texts.len() != items.len() {
                return Err(missing().into());
            }
            Value::Array(texts)
        }
        Some(Input::Object(fields)) => {
            let mut object = Map::new();
            for (key, value) in fields {
                let Input::Text(text) = value else {
                    return Err(missing().into());
                };
                object.insert(key.clone(), json!(text));
            }
            Value::Object(object)
        }
        // A nested array: `id.*` string fails it.
        Some(Input::Other) => return Err(missing().into()),
    };

    let current = match request.input("current") {
        None | Some(Input::Null) => None,
        Some(Input::Text(text)) => Some(text.clone()),
        Some(_) => return Err(missing().into()),
    };

    let position = match request.input("position") {
        None | Some(Input::Null) => 0,
        Some(Input::Text(text)) => {
            if !(is_numeric(text) && is_int_text(text)) || php::intval(text) < 0 {
                return Err(missing().into());
            }
            php::intval(text)
        }
        Some(Input::Number(number)) => match number.as_i64() {
            Some(value) if value >= 0 => value,
            _ => return Err(missing().into()),
        },
        Some(_) => return Err(missing().into()),
    };

    let client = match request.input("c") {
        None | Some(Input::Null) => None,
        Some(Input::Text(text)) if text.chars().count() <= 255 => Some(text.clone()),
        Some(_) => return Err(missing().into()),
    };

    Ok((ids, current, position, client))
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
