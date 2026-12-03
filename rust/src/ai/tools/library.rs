//! `FindInLibrary`.

use async_trait::async_trait;
use serde_json::{Value, json};

use super::{request, tool};
use crate::ai::Tool;
use crate::helpers::php;
use crate::queries::Viewer;
use crate::repositories::{self, albums, artists};

/// The most results one search answers with.
const RESULT_LIMIT: usize = 25;

tool!(FindInLibrary);

#[async_trait]
impl Tool for FindInLibrary {
    fn name(&self) -> &str {
        "FindInLibrary"
    }

    fn description(&self) -> String {
        "List songs, albums or artists in the user's library without playing anything. Use this when the user asks whether they have something (e.g. \"do I have anything by Björk?\") or wants to see what matches (e.g. \"which albums are from 1997?\"). To find albums by release year, set from_year and to_year; add a query to narrow them down further.".to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "type": {
                    "type": "string",
                    "enum": ["songs", "albums", "artists"],
                    "description": "What to list",
                },
                "query": {
                    "type": "string",
                    "description": "Search keywords, such as an artist name, album name or song title",
                },
                "from_year": {
                    "type": "integer",
                    "description": "Albums only: the first release year to include",
                },
                "to_year": {
                    "type": "integer",
                    "description": "Albums only: the last release year to include",
                },
            },
            "required": ["type"],
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        let viewer = self.context.viewer().await?;

        // PHP's `match` compares strictly, so a missing or non-string `type` lists nothing.
        let lines = match arguments.get("type").and_then(Value::as_str) {
            Some("songs") => find_songs(arguments, &viewer).await?,
            Some("albums") => find_albums(arguments, &viewer).await?,
            Some("artists") => find_artists(arguments, &viewer).await?,
            _ => Vec::new(),
        };

        if lines.is_empty() {
            return Ok("Nothing in the library matches.".to_owned());
        }

        let count = lines.len();
        let mut response = format!(
            "Found {count} result(s):\n{}",
            lines
                .iter()
                .map(|line| format!("- {line}"))
                .collect::<Vec<_>>()
                .join("\n")
        );

        if count == RESULT_LIMIT {
            response.push_str(&format!(
                "\n\nOnly the first {RESULT_LIMIT} are listed; there may be more."
            ));
        }

        Ok(response)
    }
}

/// `findSongs`.
async fn find_songs(arguments: &Value, viewer: &Viewer) -> laravel::Result<Vec<String>> {
    let Some(query) = request::isset(arguments, "query") else {
        return Ok(Vec::new());
    };

    let songs = repositories::songs::search(&request::string(query)?, RESULT_LIMIT as u64, viewer).await?;

    Ok(songs
        .iter()
        .map(|song| {
            format!(
                "{} by {}, on {}",
                song.title(),
                song.artist_name.as_deref().unwrap_or_default(),
                song.album_name.as_deref().unwrap_or_default(),
            )
        })
        .collect())
}

/// `findAlbums`.
async fn find_albums(arguments: &Value, viewer: &Viewer) -> laravel::Result<Vec<String>> {
    let query = arguments.get("query").filter(|query| !query.is_null());
    let has_year_range =
        request::isset(arguments, "from_year").is_some() || request::isset(arguments, "to_year").is_some();

    if !has_year_range && query.is_none_or(|query| !php::truthy_value(query)) {
        return Ok(Vec::new());
    }

    // `(int) ($request['from_year'] ?? $request['to_year'])` and the other way around: a year
    // that is null falls back to its sibling, and both fall back to 0.
    let year = |key: &str, other: &str| {
        request::isset(arguments, key)
            .or_else(|| request::isset(arguments, other))
            .map_or(0, php::int)
    };
    let from_year = year("from_year", "to_year");
    let to_year = year("to_year", "from_year");

    let albums = if !has_year_range {
        albums::search(
            &request::string(query.expect("checked truthy above"))?,
            RESULT_LIMIT,
            viewer,
        )
        .await?
    } else if query.is_none_or(|query| !php::truthy_value(query)) {
        albums::get_by_year_range(from_year, to_year, RESULT_LIMIT as u64, 0, viewer).await?
    } else {
        let (low, high) = (from_year.min(to_year), from_year.max(to_year));
        albums::search(
            &request::string(query.expect("checked truthy above"))?,
            usize::MAX,
            viewer,
        )
        .await?
        .into_iter()
        // PHP's `null >= int` compares as 0, so an album without a year matches a range holding 0.
        .filter(|album| {
            let year = i64::from(album.year.unwrap_or(0));
            year >= low && year <= high
        })
        .take(RESULT_LIMIT)
        .collect::<Vec<_>>()
    };

    // PHP's `Album::$with` eager-loads the artist on every fetch, which the messages read.
    let albums = crate::http::resources::load_album_relations(albums).await?;

    Ok(albums
        .iter()
        .map(|album| {
            let artist = album.artist.as_ref().map(|artist| artist.name()).unwrap_or_default();
            let year = album
                .year
                .filter(|year| *year != 0)
                .map_or(String::new(), |year| format!(" ({year})"));
            format!("{} by {artist}{year}", album.name())
        })
        .collect())
}

/// `findArtists`.
async fn find_artists(arguments: &Value, viewer: &Viewer) -> laravel::Result<Vec<String>> {
    let Some(query) = request::isset(arguments, "query") else {
        return Ok(Vec::new());
    };

    let artists = artists::search(&request::string(query)?, RESULT_LIMIT, viewer).await?;

    Ok(artists.iter().map(|artist| artist.name()).collect())
}
