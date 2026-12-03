//! The Subsonic resources (app/Http/Responses/Subsonic/Resources): plain arrays whose nulls the
//! response strips. Each reads what the viewer's context query gave the model, as PHP's read the
//! attributes `withUserContext` added.

use std::collections::BTreeMap;

use laravel::time::civil::DateTime;
use serde_json::{Map, Value, json};

use crate::helpers::php;
use crate::models::{Album, Artist, Playlist, Song};
use crate::queries::InUserContext;
use crate::values::GenreSummary;

/// `IndexesResource::IGNORED_ARTICLES`.
pub const IGNORED_ARTICLES: &str = "The El La Los Las Le Les";

/// Carbon's `toIso8601String` in the app's timezone, which koel fixes to UTC.
pub fn iso8601(time: Option<DateTime>) -> Value {
    time.map_or(Value::Null, |time| {
        Value::from(time.strftime("%Y-%m-%dT%H:%M:%S+00:00").to_string())
    })
}

/// `(int) ($model->rating ?? 0) ?: null`.
fn user_rating(rating: i64) -> Value {
    if rating == 0 { Value::Null } else { json!(rating) }
}

/// `ArtistResource`.
pub fn artist(row: &InUserContext<Artist>) -> Map<String, Value> {
    let artist = &row.model;
    let has_cover = artist.image.as_deref().is_some_and(php::truthy)
        || row.album_cover.as_deref().is_some_and(php::truthy)
        || row.has_album_cover;

    object(json!({
        "id": artist.id,
        "name": artist.name(),
        "coverArt": if has_cover { json!(artist.id) } else { Value::Null },
        "albumCount": row.albums_count,
        "userRating": user_rating(row.rating),
        "starred": iso8601(row.favorited_at),
        "musicBrainzId": artist.mbid,
    }))
}

/// `AlbumResource`, with the album's song count and total length (`songs_count` and
/// `songs_sum_length`, 0 when PHP didn't load them). The album's artist must be loaded.
pub fn album(row: &InUserContext<Album>, song_count: i64, length: f64) -> Map<String, Value> {
    let album = &row.model;

    object(json!({
        "id": album.id,
        "name": album.name(),
        "artist": album.artist_name,
        "artistId": album.artist_id,
        "coverArt": album_cover_art(album),
        "songCount": song_count,
        "duration": length.round() as i64,
        "created": iso8601(album.created),
        "year": album.year,
        "userRating": user_rating(row.rating),
        "starred": iso8601(row.favorited_at),
        "played": iso8601(row.last_played_at),
        "musicBrainzId": album.mbid,
        "isCompilation": album.artist.as_ref().is_some_and(Artist::is_various),
    }))
}

/// `AlbumChildResource`: an album as a directory of `getMusicDirectory`.
pub fn album_child(album: &Album) -> Map<String, Value> {
    object(json!({
        "id": album.id,
        "parent": album.artist_id,
        "isDir": true,
        "title": album.name(),
        "artist": album.artist_name,
        "artistId": album.artist_id,
        "coverArt": album_cover_art(album),
        "year": album.year,
        "created": iso8601(album.created),
    }))
}

fn album_cover_art(album: &Album) -> Value {
    if album.cover.as_deref().is_some_and(php::truthy) {
        json!(album.id)
    } else {
        Value::Null
    }
}

/// `SongResource`. The song's album, with its artist, and its genres must be loaded.
pub fn song(row: &InUserContext<Song>) -> Map<String, Value> {
    let song = &row.model;
    let album = song.album.as_ref();
    let album_artist = album.and_then(|album| album.artist.as_ref());
    let genre = song.genre();

    object(json!({
        "id": song.id,
        "parent": song.album_id,
        "isDir": false,
        "title": song.title(),
        "album": song.album_name,
        "artist": song.artist_name,
        "track": song.track.filter(|track| *track != 0),
        "year": song.year,
        "genre": if php::truthy(&genre) { json!(genre) } else { Value::Null },
        "coverArt": if album.and_then(|album| album.cover.as_deref()).is_some_and(php::truthy) {
            json!(song.album_id)
        } else {
            Value::Null
        },
        "size": song.file_size,
        "contentType": song.mime_type,
        "suffix": extension(&song.path).filter(|extension| php::truthy(extension)),
        "duration": song.length.round() as i64,
        "created": iso8601(song.created),
        "albumId": song.album_id,
        "artistId": song.artist_id,
        "type": "music",
        "discNumber": if song.disc == 0 { Value::Null } else { json!(song.disc) },
        "isVideo": false,
        "userRating": user_rating(row.rating),
        "starred": iso8601(row.favorited_at),
        "played": iso8601(row.last_played_at),
        "musicBrainzId": song.mbid,
        "displayAlbumArtist": album_artist.map(Artist::name),
        "albumArtists": album_artist.map(|artist| json!([{ "id": artist.id, "name": artist.name() }])),
    }))
}

/// `pathinfo($path, PATHINFO_EXTENSION)`: what follows the last dot of the base name, if it has
/// one.
fn extension(path: &str) -> Option<&str> {
    let trimmed = path.trim_end_matches('/');
    let name = trimmed.rsplit('/').next().unwrap_or(trimmed);

    name.rfind('.').map(|dot| &name[dot + 1..])
}

/// `PlaylistResource`, with the playlist's song count and total length (`playables_count` and
/// `playables_sum_length`, 0 when PHP didn't load them) and its owner's email.
pub fn playlist(playlist: &Playlist, owner_email: &str, song_count: i64, length: f64) -> Map<String, Value> {
    #[allow(clippy::cast_possible_truncation, reason = "PHP's (int) round(..)")]
    let duration = length.round() as i64;

    object(json!({
        "id": playlist.id,
        "name": playlist.name,
        "comment": playlist.description,
        "owner": owner_email,
        "public": false,
        "songCount": song_count,
        "duration": duration,
        "created": iso8601(playlist.created),
        "changed": iso8601(playlist.updated),
        "coverArt": if playlist.cover.as_deref().is_some_and(php::truthy) {
            json!(playlist.id)
        } else {
            Value::Null
        },
    }))
}

/// `DirectoryResource::forArtist`.
pub fn artist_directory(artist: &Artist, albums: &[InUserContext<Album>]) -> Map<String, Value> {
    object(json!({
        "id": artist.id,
        "name": artist.name(),
        "child": albums.iter().map(|row| album_child(&row.model)).collect::<Vec<_>>(),
    }))
}

/// `DirectoryResource::forAlbum`.
pub fn album_directory(album: &Album, songs: &[InUserContext<Song>]) -> Map<String, Value> {
    object(json!({
        "id": album.id,
        "parent": album.artist_id,
        "name": album.name(),
        "child": songs.iter().map(song).collect::<Vec<_>>(),
    }))
}

/// `GenreResource`.
pub fn genre(genre: &GenreSummary, album_count: i64) -> Map<String, Value> {
    object(json!({
        "songCount": genre.song_count,
        "albumCount": album_count,
        "value": genre.name,
    }))
}

/// `IndexesResource`: the artists by the letter of their name, leaving out an ignored article.
pub fn indexes(artists: &[InUserContext<Artist>]) -> Map<String, Value> {
    let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for row in artists {
        groups
            .entry(index_letter(&row.model.name()))
            .or_default()
            .push(Value::Object(artist(row)));
    }

    object(json!({
        "ignoredArticles": IGNORED_ARTICLES,
        "index": groups
            .into_iter()
            .map(|(name, artists)| json!({ "name": name, "artist": artists }))
            .collect::<Vec<_>>(),
    }))
}

/// `IndexesResource::indexLetter`: the upper-cased first letter after an ignored article, or `#`
/// when that isn't ASCII letters (Laravel's `Str::upper` maps some letters to several, such as
/// `ß` to `SS`).
fn index_letter(name: &str) -> String {
    let mut name = laravel_trim(name);
    let lower = name.to_lowercase();

    for article in IGNORED_ARTICLES.split(' ') {
        let prefix = format!("{} ", article.to_lowercase());
        if lower.starts_with(&prefix) {
            let skip = name
                .char_indices()
                .nth(prefix.chars().count())
                .map_or(name.len(), |(index, _)| index);
            name = &name[skip..];
            break;
        }
    }

    let first: String = php::trim(name)
        .chars()
        .next()
        .map(|first| first.to_uppercase().collect())
        .unwrap_or_default();

    if !first.is_empty() && first.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        first
    } else {
        "#".to_owned()
    }
}

/// Laravel's `Str::trim`: ASCII whitespace, NUL and the invisible characters of
/// `Str::INVISIBLE_CHARACTERS`.
fn laravel_trim(value: &str) -> &str {
    const INVISIBLE: &[char] = &[
        '\u{0009}',
        '\u{0020}',
        '\u{00A0}',
        '\u{00AD}',
        '\u{034F}',
        '\u{061C}',
        '\u{115F}',
        '\u{1160}',
        '\u{17B4}',
        '\u{17B5}',
        '\u{180E}',
        '\u{2000}',
        '\u{2001}',
        '\u{2002}',
        '\u{2003}',
        '\u{2004}',
        '\u{2005}',
        '\u{2006}',
        '\u{2007}',
        '\u{2008}',
        '\u{2009}',
        '\u{200A}',
        '\u{200B}',
        '\u{200C}',
        '\u{200D}',
        '\u{200E}',
        '\u{200F}',
        '\u{202F}',
        '\u{205F}',
        '\u{2060}',
        '\u{2061}',
        '\u{2062}',
        '\u{2063}',
        '\u{2064}',
        '\u{2065}',
        '\u{206A}',
        '\u{206B}',
        '\u{206C}',
        '\u{206D}',
        '\u{206E}',
        '\u{206F}',
        '\u{3000}',
        '\u{2800}',
        '\u{3164}',
        '\u{FEFF}',
        '\u{FFA0}',
        '\u{1D159}',
        '\u{1D173}',
        '\u{1D174}',
        '\u{1D175}',
        '\u{1D176}',
        '\u{1D177}',
        '\u{1D178}',
        '\u{1D179}',
        '\u{1D17A}',
        '\u{E0020}',
    ];

    value.trim_matches(|char: char| {
        matches!(char, ' ' | '\t' | '\n' | '\r' | '\u{0B}' | '\u{0C}' | '\0') || INVISIBLE.contains(&char)
    })
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => unreachable!("resources are objects"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_letters_skip_articles_and_take_ascii_letters_only() {
        for (name, letter) in [
            ("Abba", "A"),
            ("The Beatles", "B"),
            ("the beatles", "B"),
            ("  The  Spaced", "S"),
            ("Los Lobos", "L"),
            ("Les Rita Mitsouko", "R"),
            ("Theatre", "T"),
            ("The", "T"),
            ("The ", "T"),
            ("The  ", "T"),
            ("100 gecs", "#"),
            ("Élan", "#"),
            ("坂本龍一", "#"),
            ("ßtar", "SS"),
            ("\u{FEFF}abba", "A"),
            ("", "#"),
        ] {
            assert_eq!(index_letter(name), letter, "{name:?}");
        }
    }

    #[test]
    fn extensions_follow_pathinfo() {
        assert_eq!(extension("/music/a.mp3"), Some("mp3"));
        assert_eq!(extension("/music/a.b/c"), None);
        assert_eq!(extension("/music/a."), Some(""));
        assert_eq!(extension("https://host/x.mp3?a=b.c"), Some("c"));
        assert_eq!(extension("/music/a.flac/"), Some("flac"));
    }
}
