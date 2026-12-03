//! The play tools: `PlayAlbum`, `PlayArtist`, `PlayFavorites`, `PlayLeastPlayed`, `PlayMostPlayed`,
//! `PlayMostPlayedAlbum`, `PlayMostPlayedArtist`, `PlayRecentlyAdded`, `PlayRecentlyAddedAlbum`,
//! `PlayRecentlyAddedArtist`, `PlayRecentlyPlayed`, `PlaySimilarSongs`, `PlaySongs`,
//! `PlaySongsByGenre` and `PlaySongsByLyrics`.

use async_trait::async_trait;
use serde_json::{Value, json};

use super::{boolean, request};
use crate::ai::Tool;
use crate::ai::result::Outcome;
use crate::ai::services::{PlaybackService, SongRequestResolver};
use crate::enums::PlayableType;
use crate::helpers::php;
use crate::repositories::{self, albums, artists, genres};

/// The verb and suffix of the messages that play or queue, from `queue` as PHP casts it.
fn queued(queue: bool) -> (&'static str, &'static str) {
    if queue {
        ("Added", " to the queue")
    } else {
        ("Playing", "")
    }
}

use super::tool;

tool!(PlayAlbum);

#[async_trait]
impl Tool for PlayAlbum {
    fn name(&self) -> &str {
        "PlayAlbum"
    }

    fn description(&self) -> String {
        "Play all songs from a specific album. Use this when the user wants to listen to an album by name.".to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "The album name (or partial name) to search for",
                },
                "queue": PlaybackService::queue_schema()["queue"].clone(),
            },
            "required": ["name"],
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        let viewer = self.context.viewer().await?;
        let name = arguments.get("name").map_or(Ok(String::new()), request::string)?;
        let albums = albums::search(&name, 1, &viewer).await?;

        match albums.first() {
            None => Ok(format!("No album matching \"{name}\" found.")),
            Some(album) => self.parts.playback.play_album(album, &viewer, arguments).await,
        }
    }
}

tool!(PlayArtist);

#[async_trait]
impl Tool for PlayArtist {
    fn name(&self) -> &str {
        "PlayArtist"
    }

    fn description(&self) -> String {
        "Play all songs by a specific artist. Use this when the user wants to listen to a particular artist.".to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "The artist name (or partial name) to search for",
                },
                "queue": PlaybackService::queue_schema()["queue"].clone(),
            },
            "required": ["name"],
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        let viewer = self.context.viewer().await?;
        let name = arguments.get("name").map_or(Ok(String::new()), request::string)?;
        let artists = artists::search(&name, 1, &viewer).await?;

        match artists.first() {
            None => Ok(format!("No artist matching \"{name}\" found.")),
            Some(artist) => self.parts.playback.play_artist(artist, &viewer, arguments).await,
        }
    }
}

tool!(PlayFavorites);

#[async_trait]
impl Tool for PlayFavorites {
    fn name(&self) -> &str {
        "PlayFavorites"
    }

    fn description(&self) -> String {
        "Play the user's favorite (liked) songs. Use this when the user wants to listen to their favorites, liked songs, or loved songs."
            .to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "queue": PlaybackService::queue_schema()["queue"].clone() },
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        let viewer = self.context.viewer().await?;
        let songs = repositories::songs::get_favorites(&viewer, Some(PlayableType::Song)).await?;

        if songs.is_empty() {
            return Ok("You have no favorite songs yet.".to_owned());
        }

        let count = songs.len();
        let queue = self.parts.playback.queue_songs(songs, arguments).await?;
        let (verb, suffix) = queued(queue);

        Ok(format!("{verb} {count} favorite song(s){suffix}."))
    }
}

tool!(PlayLeastPlayed);

#[async_trait]
impl Tool for PlayLeastPlayed {
    fn name(&self) -> &str {
        "PlayLeastPlayed"
    }

    fn description(&self) -> String {
        "Play songs the user has rarely or never listened to. Use this when the user wants to rediscover songs, listen to something they haven't heard, or play their least played tracks."
            .to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "limit": PlaybackService::limit_schema("Number of songs to play. Default 50")["limit"].clone(),
                "queue": PlaybackService::queue_schema()["queue"].clone(),
            },
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        let viewer = self.context.viewer().await?;
        let limit = PlaybackService::extract_limit(arguments, 50)?;
        let songs = repositories::songs::get_least_played(limit, &viewer, Some(PlayableType::Song)).await?;

        if songs.is_empty() {
            return Ok("No songs found in the library.".to_owned());
        }

        let count = songs.len();
        let queue = self.parts.playback.queue_songs(songs, arguments).await?;
        let (verb, suffix) = queued(queue);

        Ok(format!("{verb} {count} rarely or never played song(s){suffix}."))
    }
}

tool!(PlayMostPlayed);

#[async_trait]
impl Tool for PlayMostPlayed {
    fn name(&self) -> &str {
        "PlayMostPlayed"
    }

    fn description(&self) -> String {
        "Play the user's most played songs. Use this when the user wants to listen to their top tracks, most listened, or most played songs."
            .to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "limit": PlaybackService::limit_schema("Number of top songs to play. Default 50")["limit"].clone(),
                "queue": PlaybackService::queue_schema()["queue"].clone(),
            },
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        let viewer = self.context.viewer().await?;
        let limit = PlaybackService::extract_limit(arguments, 50)?;
        let songs = repositories::songs::get_most_played(limit, &viewer, Some(PlayableType::Song)).await?;

        if songs.is_empty() {
            return Ok("No play history found yet.".to_owned());
        }

        let count = songs.len();
        let queue = self.parts.playback.queue_songs(songs, arguments).await?;
        let (verb, suffix) = queued(queue);

        Ok(format!("{verb} your top {count} most played song(s){suffix}."))
    }
}

tool!(PlayMostPlayedAlbum);

#[async_trait]
impl Tool for PlayMostPlayedAlbum {
    fn name(&self) -> &str {
        "PlayMostPlayedAlbum"
    }

    fn description(&self) -> String {
        "Play the user's most played (top) album. Use this when the user wants to listen to their favorite or most listened-to album."
            .to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "queue": PlaybackService::queue_schema()["queue"].clone() },
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        let viewer = self.context.viewer().await?;
        let albums = albums::get_most_played(1, 0, &viewer).await?;

        match albums.first() {
            None => Ok("No play history found yet.".to_owned()),
            Some(album) => self.parts.playback.play_album(album, &viewer, arguments).await,
        }
    }
}

tool!(PlayMostPlayedArtist);

#[async_trait]
impl Tool for PlayMostPlayedArtist {
    fn name(&self) -> &str {
        "PlayMostPlayedArtist"
    }

    fn description(&self) -> String {
        "Play all songs by the user's most played (top) artist. Use this when the user wants to listen to their favorite or most listened-to artist."
            .to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "queue": PlaybackService::queue_schema()["queue"].clone() },
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        let viewer = self.context.viewer().await?;
        let artists = artists::get_most_played(1, &viewer).await?;

        match artists.first() {
            None => Ok("No play history found yet.".to_owned()),
            Some(artist) => self.parts.playback.play_artist(artist, &viewer, arguments).await,
        }
    }
}

tool!(PlayRecentlyAdded);

#[async_trait]
impl Tool for PlayRecentlyAdded {
    fn name(&self) -> &str {
        "PlayRecentlyAdded"
    }

    fn description(&self) -> String {
        "Play songs recently added to the user's library. Use this when the user wants to listen to new additions, recently added, or newly imported songs."
            .to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "limit": PlaybackService::limit_schema("Number of recently added songs to play. Default 50")["limit"].clone(),
                "queue": PlaybackService::queue_schema()["queue"].clone(),
            },
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        let viewer = self.context.viewer().await?;
        let limit = PlaybackService::extract_limit(arguments, 50)?;
        let songs = repositories::songs::get_recently_added(limit, &viewer).await?;

        if songs.is_empty() {
            return Ok("No songs found in the library.".to_owned());
        }

        let count = songs.len();
        let queue = self.parts.playback.queue_songs(songs, arguments).await?;
        let (verb, suffix) = queued(queue);

        Ok(format!("{verb} {count} recently added song(s){suffix}."))
    }
}

tool!(PlayRecentlyAddedAlbum);

#[async_trait]
impl Tool for PlayRecentlyAddedAlbum {
    fn name(&self) -> &str {
        "PlayRecentlyAddedAlbum"
    }

    fn description(&self) -> String {
        "Play the most recently added album in the user's library. Use this when the user wants to listen to the latest or newest album added."
            .to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "queue": PlaybackService::queue_schema()["queue"].clone() },
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        let viewer = self.context.viewer().await?;
        let albums = albums::get_recently_added(1, 0, &viewer).await?;

        match albums.first() {
            None => Ok("No albums found in the library.".to_owned()),
            Some(album) => self.parts.playback.play_album(album, &viewer, arguments).await,
        }
    }
}

tool!(PlayRecentlyAddedArtist);

#[async_trait]
impl Tool for PlayRecentlyAddedArtist {
    fn name(&self) -> &str {
        "PlayRecentlyAddedArtist"
    }

    fn description(&self) -> String {
        "Play all songs by the most recently added artist in the user's library. Use this when the user wants to listen to the latest or newest artist added."
            .to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "queue": PlaybackService::queue_schema()["queue"].clone() },
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        let viewer = self.context.viewer().await?;
        let artists = artists::get_recently_added(1, &viewer).await?;

        match artists.first() {
            None => Ok("No artists found in the library.".to_owned()),
            Some(artist) => self.parts.playback.play_artist(artist, &viewer, arguments).await,
        }
    }
}

tool!(PlayRecentlyPlayed);

#[async_trait]
impl Tool for PlayRecentlyPlayed {
    fn name(&self) -> &str {
        "PlayRecentlyPlayed"
    }

    fn description(&self) -> String {
        "Play the user's recently played songs. Use this when the user wants to listen to what they played recently or heard last."
            .to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "limit": PlaybackService::limit_schema("Number of recent songs to play. Default 50")["limit"].clone(),
                "queue": PlaybackService::queue_schema()["queue"].clone(),
            },
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        let viewer = self.context.viewer().await?;
        let limit = PlaybackService::extract_limit(arguments, 50)?;
        let songs = repositories::songs::get_recently_played(limit, &viewer, Some(PlayableType::Song)).await?;

        if songs.is_empty() {
            return Ok("No recently played songs found.".to_owned());
        }

        let count = songs.len();
        let queue = self.parts.playback.queue_songs(songs, arguments).await?;
        let (verb, suffix) = queued(queue);

        Ok(format!("{verb} {count} recently played song(s){suffix}."))
    }
}

tool!(PlaySimilarSongs);

#[async_trait]
impl Tool for PlaySimilarSongs {
    fn name(&self) -> &str {
        "PlaySimilarSongs"
    }

    fn description(&self) -> String {
        "Find and optionally play songs similar to a given song. Finds songs by the same artist or in the same genre. Set preview=true to list the songs without playing them (for discovery or recommendation requests). Set preview=false to play or queue them immediately."
            .to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "song_title": {
                    "type": "string",
                    "description": "The title of the song to find similar songs for. If not provided, the currently playing song is used.",
                },
                "preview": {
                    "type": "boolean",
                    "description": "If true, list the songs without playing them. Use this when the user asks to discover or see similar songs. Default false.",
                },
                "limit": PlaybackService::limit_schema(
                    "Maximum number of similar songs to return. Default 20 for preview, 50 for playback",
                )["limit"].clone(),
                "queue": PlaybackService::queue_schema()["queue"].clone(),
            },
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        let viewer = self.context.viewer().await?;
        let Some(song) = SongRequestResolver::resolve_song(arguments, &self.context, "song_title").await? else {
            return Ok(
                "Could not determine which song to find similar songs for. Please specify a song title or make sure a song is currently playing."
                    .to_owned(),
            );
        };

        // `min((int) ($request['limit'] ?? $default), 500)`, with the preview's default.
        let preview = boolean(arguments, "preview");
        let default = i64::from(preview) * 20 + i64::from(!preview) * 50;
        let limit = arguments
            .get("limit")
            .filter(|limit| !limit.is_null())
            .map_or(default, php::int)
            .min(500);
        let limit = u64::try_from(limit).map_err(|_| laravel::Error::msg("The limit must not be negative."))?;

        let songs = repositories::songs::get_similar(&song, limit, &viewer).await?;

        if songs.is_empty() {
            return Ok(format!("No similar songs found for \"{}\".", song.title()));
        }

        let count = songs.len();
        let title = song.title();

        if preview {
            let list = songs
                .iter()
                .enumerate()
                .map(|(index, song)| {
                    let artist = song.artist.as_ref().map(|artist| artist.name()).unwrap_or_default();
                    format!("{}. **{}** — {artist}", index + 1, song.title())
                })
                .collect::<Vec<_>>()
                .join("\n");

            self.parts.result.set(Outcome::SuggestSongs { songs, list });

            return Ok(format!(
                "Found {count} song(s) similar to \"{title}\". Ask the user if they want to play or queue them."
            ));
        }

        let queue = self.parts.playback.queue_songs(songs, arguments).await?;
        let (verb, suffix) = queued(queue);

        Ok(format!("{verb} {count} song(s) similar to \"{title}\"{suffix}."))
    }
}

tool!(PlaySongs);

#[async_trait]
impl Tool for PlaySongs {
    fn name(&self) -> &str {
        "PlaySongs"
    }

    fn description(&self) -> String {
        "Search for songs in the user's music library and queue them for playback. Use this when the user wants to play, listen to, or queue songs. Construct a search query from the user's intent (e.g. artist name, song title, album name)."
            .to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Search keywords to find songs (e.g. artist name, song title, album name)",
                },
                "limit": PlaybackService::limit_schema("Maximum number of songs to return. Default 50")["limit"].clone(),
                "queue": PlaybackService::queue_schema()["queue"].clone(),
            },
            "required": ["query"],
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        let viewer = self.context.viewer().await?;
        let query = arguments.get("query").map_or(Ok(String::new()), request::string)?;
        let limit = PlaybackService::extract_limit(arguments, 50)?;
        let songs = repositories::songs::search(&query, limit, &viewer).await?;

        if songs.is_empty() {
            return Ok("No songs found matching the criteria.".to_owned());
        }

        let count = songs.len();
        let queue = self.parts.playback.queue_songs(songs, arguments).await?;
        let (verb, suffix) = if queue {
            ("Added", "to the queue")
        } else {
            ("Found", "and queued them for playback")
        };

        Ok(format!("{verb} {count} song(s) {suffix}."))
    }
}

tool!(PlaySongsByGenre);

#[async_trait]
impl Tool for PlaySongsByGenre {
    fn name(&self) -> &str {
        "PlaySongsByGenre"
    }

    fn description(&self) -> String {
        "Play songs from a specific genre. Use this when the user wants to listen to a genre like rock, jazz, pop, etc."
            .to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "genre": {
                    "type": "string",
                    "description": "The genre name (e.g. rock, jazz, pop, classical)",
                },
                "limit": PlaybackService::limit_schema("Maximum number of songs to return. Default 50")["limit"].clone(),
                "queue": PlaybackService::queue_schema()["queue"].clone(),
            },
            "required": ["genre"],
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        let viewer = self.context.viewer().await?;
        let name = arguments.get("genre").map_or(Ok(String::new()), request::string)?;

        let Some(genre) = genres::search_by_name(&name).await? else {
            return Ok(format!("No genre matching \"{name}\" found in the library."));
        };

        let limit = PlaybackService::extract_limit(arguments, 50)?;
        let songs = repositories::songs::get_by_genre(Some(genre.id), limit, true, &viewer, 0).await?;

        if songs.is_empty() {
            return Ok(format!("No songs found in the \"{}\" genre.", genre.name));
        }

        let count = songs.len();
        let queue = self.parts.playback.queue_songs(songs, arguments).await?;
        let (verb, suffix) = if queue {
            ("Added", "to the queue")
        } else {
            ("Found", "and queued them for playback")
        };

        Ok(format!("{verb} {count} {} song(s) {suffix}.", genre.name))
    }
}

tool!(PlaySongsByLyrics);

#[async_trait]
impl Tool for PlaySongsByLyrics {
    fn name(&self) -> &str {
        "PlaySongsByLyrics"
    }

    fn description(&self) -> String {
        "Search for songs by their lyrics and queue them for playback. Use this when the user remembers some lyrics but not the song title or artist. The lyrics do not need to be exact — partial or approximate phrases work."
            .to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "lyrics": {
                    "type": "string",
                    "description": "The lyrics or phrase the user remembers. Can be partial or approximate.",
                },
                "queue": PlaybackService::queue_schema()["queue"].clone(),
            },
            "required": ["lyrics"],
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        let viewer = self.context.viewer().await?;
        let lyrics = arguments.get("lyrics").map_or(Ok(String::new()), request::string)?;
        let songs = repositories::songs::search_by_lyrics(&lyrics, 50, &viewer).await?;

        if songs.is_empty() {
            return Ok("No songs found with matching lyrics in the library.".to_owned());
        }

        let count = songs.len();
        let titles = songs
            .iter()
            .take(5)
            .map(|song| song.title())
            .collect::<Vec<_>>()
            .join(", ");
        let queue = self.parts.playback.queue_songs(songs, arguments).await?;
        let suffix = if queue {
            "Added to the queue."
        } else {
            "Queued for playback."
        };

        Ok(format!(
            "Found {count} song(s) with matching lyrics: {titles}. {suffix}"
        ))
    }
}
