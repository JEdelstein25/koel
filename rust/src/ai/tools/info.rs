//! `GetAlbumInfo`, `GetArtistInfo`, `GetCurrentSong`, `GetLibraryStats` and `GetListeningStats`.

use async_trait::async_trait;
use serde_json::{Value, json};

use super::{request, tool};
use crate::ai::Tool;
use crate::enums::ListeningPeriod;
use crate::helpers::php;
use crate::http::resources::load_album_relations;
use crate::repositories::{self, albums, artists, radio_stations};
use crate::services::integrations::encyclopedia_service;
use crate::services::{library_summary_service, listening_statistics_service};

tool!(GetAlbumInfo);

#[async_trait]
impl Tool for GetAlbumInfo {
    fn name(&self) -> &str {
        "GetAlbumInfo"
    }

    fn description(&self) -> String {
        "Get information about an album, including its description, track listing, and library stats. Use this when the user asks about an album or wants to know more about it.".to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": { "type": "string", "description": "The album name to look up" },
            },
            "required": ["name"],
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        let viewer = self.context.viewer().await?;
        let name = arguments.get("name").map_or(Ok(String::new()), request::string)?;
        let albums = albums::search(&name, 1, &viewer).await?;

        let Some(album) = load_album_relations(albums).await?.into_iter().next() else {
            return Ok(format!("No album matching \"{name}\" found in the library."));
        };

        let (mut model, _) = album.take_model();
        let songs = repositories::songs::get_by_album(model.id.as_str(), &viewer).await?;
        let info = encyclopedia_service::get_album_information(&mut model).await?;

        let artist = model.artist.as_ref().map(|artist| artist.name()).unwrap_or_default();
        let mut response = format!(
            "\"{}\" by {artist} — {} song(s) in your library.",
            model.name(),
            songs.len()
        );

        if let Some(summary) = info
            .as_ref()
            .map(|info| &info.wiki)
            .filter(|wiki| php::truthy(&wiki.summary))
        {
            response.push_str(&format!("\n\n{}", php::strip_tags(&summary.summary)));
        }

        if info.as_ref().is_some_and(|info| !info.tracks.is_empty()) {
            let track_list = info
                .as_ref()
                .map(|info| &info.tracks)
                .expect("checked above")
                .iter()
                .enumerate()
                .map(|(index, track)| format!("{}. {}", index + 1, track.title.as_deref().unwrap_or_default()))
                .collect::<Vec<_>>()
                .join("\n");
            response.push_str(&format!("\n\nTrack listing:\n{track_list}"));
        }

        if let Some(url) = info.and_then(|info| info.url).filter(|url| php::truthy(url)) {
            response.push_str(&format!("\n\nMore info: {url}"));
        }

        Ok(response)
    }
}

tool!(GetArtistInfo);

#[async_trait]
impl Tool for GetArtistInfo {
    fn name(&self) -> &str {
        "GetArtistInfo"
    }

    fn description(&self) -> String {
        "Get information about an artist, including their biography and library stats. Use this when the user asks about an artist, wants to know more about them, or asks \"who is [artist]\".".to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": { "type": "string", "description": "The artist name to look up" },
            },
            "required": ["name"],
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        let viewer = self.context.viewer().await?;
        let name = arguments.get("name").map_or(Ok(String::new()), request::string)?;
        let artists = artists::search(&name, 1, &viewer).await?;

        let Some(mut artist) = artists.into_iter().next().map(|row| row.take_model().0) else {
            return Ok(format!("No artist matching \"{name}\" found in the library."));
        };

        let songs = repositories::songs::get_by_artist(artist.id.as_str(), &viewer).await?;
        let info = encyclopedia_service::get_artist_information(&mut artist).await?;

        let mut response = format!("\"{}\" — {} song(s) in your library.", artist.name(), songs.len());

        if let Some(summary) = info
            .as_ref()
            .map(|info| &info.bio)
            .filter(|bio| php::truthy(&bio.summary))
        {
            response.push_str(&format!("\n\nBio: {}", php::strip_tags(&summary.summary)));
        }

        if let Some(url) = info.and_then(|info| info.url).filter(|url| php::truthy(url)) {
            response.push_str(&format!("\n\nMore info: {url}"));
        }

        Ok(response)
    }
}

tool!(GetCurrentSong);

#[async_trait]
impl Tool for GetCurrentSong {
    fn name(&self) -> &str {
        "GetCurrentSong"
    }

    fn description(&self) -> String {
        "Get information about what is currently playing (a song or a radio station). Use this when the user asks \"what's playing\", \"what song is this\", \"current song\", etc.".to_owned()
    }

    fn schema(&self) -> Value {
        json!({})
    }

    async fn handle(&self, _arguments: &Value) -> laravel::Result<String> {
        let radio_enabled = laravel::config().section::<crate::config::koel::Koel>().radio_enabled;

        if radio_enabled && let Some(id) = self.context.current_radio_station_id.as_deref() {
            let viewer = self.context.viewer().await?;
            if let Some(station) = radio_stations::get_many(&[id.to_owned()], false, &viewer)
                .await?
                .into_iter()
                .next()
            {
                let mut response = format!("Currently streaming radio station: **{}**", station.name);
                if php::truthy(&station.url) {
                    response.push_str(&format!("\nURL: {}", station.url));
                }

                return Ok(response);
            }
        }

        if let Some(id) = self.context.current_song_id.as_deref() {
            let viewer = self.context.viewer().await?;
            if let Some(song) = repositories::songs::find_one(id, &viewer).await? {
                let mut parts = vec![format!("Currently playing: **{}**", song.title())];

                if song.artist_name.as_ref().is_some_and(|name| php::truthy(name)) {
                    parts.push(format!("Artist: {}", song.artist_name.as_deref().unwrap_or_default()));
                }

                if song.album_name.as_ref().is_some_and(|name| php::truthy(name)) {
                    parts.push(format!("Album: {}", song.album_name.as_deref().unwrap_or_default()));
                }

                if song.year.is_some_and(|year| year != 0) {
                    parts.push(format!("Year: {}", song.year.unwrap_or_default()));
                }

                let genres = song.genres.try_loaded().unwrap_or(&[]);
                if !genres.is_empty() {
                    let names = genres
                        .iter()
                        .map(|genre| genre.name.clone())
                        .collect::<Vec<_>>()
                        .join(", ");
                    parts.push(format!("Genre: {names}"));
                }

                if let Some(mut artist) = song.artist.try_loaded().and_then(|artist| artist.as_ref().cloned())
                    && let Some(info) = encyclopedia_service::get_artist_information(&mut artist)
                        .await?
                        .filter(|info| php::truthy(&info.bio.summary))
                {
                    parts.push(format!("\nAbout the artist: {}", php::strip_tags(&info.bio.summary)));
                }

                if let Some(mut album) = song.album.try_loaded().and_then(|album| album.as_ref().cloned())
                    && let Some(info) = encyclopedia_service::get_album_information(&mut album)
                        .await?
                        .filter(|info| php::truthy(&info.wiki.summary))
                {
                    parts.push(format!("\nAbout the album: {}", php::strip_tags(&info.wiki.summary)));
                }

                return Ok(parts.join("\n"));
            }
        }

        Ok("Nothing is currently playing.".to_owned())
    }
}

tool!(GetLibraryStats);

#[async_trait]
impl Tool for GetLibraryStats {
    fn name(&self) -> &str {
        "GetLibraryStats"
    }

    fn description(&self) -> String {
        "Get the size of the user's music library: how many songs, their total length, and the biggest genres. Use this when the user asks how much music they have, how long it would take to listen to everything, or which genres make up their library.".to_owned()
    }

    fn schema(&self) -> Value {
        json!({})
    }

    async fn handle(&self, _arguments: &Value) -> laravel::Result<String> {
        let viewer = self.context.viewer().await?;
        let song_count = library_summary_service::get_song_count(&viewer).await?;

        if song_count == 0 {
            return Ok("The library has no songs yet.".to_owned());
        }

        let total_length =
            super::super::interval::for_humans(library_summary_service::get_total_song_length(&viewer).await?);

        let mut genres = library_summary_service::get_genre_summaries(&viewer).await?;
        // Laravel's `sortByDesc` keeps the genre-name order of the summary itself.
        genres.sort_by_key(|genre| std::cmp::Reverse(genre.song_count));

        let top_genres = genres
            .into_iter()
            .take(10)
            .map(|genre| format!("- {}: {} song(s)", genre.name, genre.song_count))
            .collect::<Vec<_>>()
            .join("\n");

        let mut response = format!("{song_count} song(s), {total_length} of music in total.");

        if php::truthy(&top_genres) {
            response.push_str(&format!("\n\nBiggest genres:\n{top_genres}"));
        }

        Ok(response)
    }
}

tool!(GetListeningStats);

#[async_trait]
impl Tool for GetListeningStats {
    fn name(&self) -> &str {
        "GetListeningStats"
    }

    fn description(&self) -> String {
        "Get the user's listening statistics for a period: how much they listened, and their top songs, artists, albums and genres. Use this when the user asks what they listened to most, how much they listened, or who their top artists are. This only answers; it does not play anything.".to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "period": {
                    "type": "string",
                    "enum": ["week", "month", "year", "all"],
                    "description": "The period to look at: the last week, month, year, or all time. Default \"month\".",
                },
            },
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        // `ListeningPeriod::tryFrom($request['period'] ?? '') ?? ListeningPeriod::MONTH`, with
        // `config('app.timezone')`, which koel leaves at Laravel's `UTC`.
        let period = arguments
            .get("period")
            .filter(|period| !period.is_null())
            .and_then(|period| ListeningPeriod::from_value(&request::string(period).ok()?))
            .unwrap_or(ListeningPeriod::Month);

        let viewer = self.context.viewer().await?;
        let statistics =
            listening_statistics_service::get_statistics(&viewer, period, &laravel::time::tz::TimeZone::UTC).await?;

        if statistics.summary.plays == 0 {
            return Ok("No listening history for this period.".to_owned());
        }

        let summary = &statistics.summary;
        let mut lines = vec![format!(
            "{} play(s), {} of listening, {} different song(s) by {} artist(s).",
            summary.plays,
            duration(summary.listening_time),
            summary.song_count,
            summary.artist_count,
        )];

        lines.push(top_list(
            "Top songs",
            statistics.top_songs.iter().take(5).map(|entry| {
                format!(
                    "{} by {} ({} play(s))",
                    entry.song.title(),
                    entry.song.artist_name.as_deref().unwrap_or_default(),
                    entry.plays,
                )
            }),
        ));

        lines.push(top_list(
            "Top artists",
            statistics
                .top_artists
                .iter()
                .take(5)
                .map(|entry| format!("{} ({})", entry.artist.name(), duration(entry.listening_time))),
        ));

        lines.push(top_list(
            "Top albums",
            statistics.top_albums.iter().take(5).map(|entry| {
                format!(
                    "{} by {} ({})",
                    entry.album.name(),
                    entry
                        .album
                        .artist
                        .as_ref()
                        .map(|artist| artist.name())
                        .unwrap_or_default(),
                    duration(entry.listening_time),
                )
            }),
        ));

        lines.push(top_list(
            "Top genres",
            statistics
                .top_genres
                .iter()
                .take(5)
                .map(|entry| format!("{} ({})", entry.name, duration(entry.listening_time))),
        ));

        Ok(lines
            .into_iter()
            .filter(|line| php::truthy(line))
            .collect::<Vec<_>>()
            .join("\n\n"))
    }
}

/// `formatTopList`: the heading and `- item` lines, or nothing without entries.
fn top_list(heading: &str, items: impl Iterator<Item = String>) -> String {
    let items = items.map(|item| format!("- {item}")).collect::<Vec<_>>().join("\n");

    format!("{heading}:\n{items}")
}

/// `formatDuration`.
fn duration(seconds: f64) -> String {
    super::super::interval::for_humans(seconds)
}
