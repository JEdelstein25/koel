//! `GetLyrics` and `UpdateSongLyrics`.

use async_trait::async_trait;
use laravel::auth::Authorizable;
use serde_json::{Value, json};

use super::{request, tool};
use crate::ai::Tool;
use crate::ai::result::Outcome;
use crate::ai::services::SongRequestResolver;
use crate::policies::SongPolicy;
use crate::repositories::songs::SongRow;

/// The message both lyrics tools answer when they have no song to act on.
fn not_found() -> String {
    "Could not find the song. Please specify a title or make sure a song is currently playing.".to_owned()
}

tool!(GetLyrics);

#[async_trait]
impl Tool for GetLyrics {
    fn name(&self) -> &str {
        "GetLyrics"
    }

    fn description(&self) -> String {
        "Get the lyrics of a song. Use this when the user wants to see or read the lyrics of a song. Can get lyrics for the currently playing song or search by title.".to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Search keywords to find a specific song by title. Only provide this when the user explicitly names a different song. Omit this parameter to use the currently playing song.",
                },
            },
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        let Some(song) = SongRequestResolver::resolve_song(arguments, &self.context, "query").await? else {
            return Ok(not_found());
        };

        if !crate::helpers::php::truthy(&song.lyrics()) {
            return Ok(format!(
                "No lyrics available for \"{}\" by {}. Ask the user if they would like you to search the web for the lyrics.",
                song.title(),
                artist_name(&song),
            ));
        }

        self.parts.result.set(Outcome::ShowLyrics { lyrics: song.lyrics() });

        Ok(format!(
            "Here are the lyrics for \"{}\" by {}.",
            song.title(),
            artist_name(&song)
        ))
    }
}

tool!(UpdateSongLyrics);

#[async_trait]
impl Tool for UpdateSongLyrics {
    fn name(&self) -> &str {
        "UpdateSongLyrics"
    }

    fn description(&self) -> String {
        "Update or add lyrics to a song. Use this after searching the web for lyrics to save them to the song in the library. Can target the currently playing song or find a song by title. When searching for lyrics, prefer synchronized/LRC format (with timestamps like [00:12.34]) over plain text lyrics, as Koel supports synced lyrics playback.".to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "lyrics": {
                    "type": "string",
                    "description": "The lyrics text to save.",
                },
                "query": {
                    "type": "string",
                    "description": "Search keywords to find the song. If omitted, the currently playing song will be used.",
                },
            },
            "required": ["lyrics"],
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        let Some(song) = SongRequestResolver::resolve_song(arguments, &self.context, "query").await? else {
            return Ok(not_found());
        };

        let user = &self.context.user;
        if !user.can(SongPolicy::edit, &song).await? {
            return Ok(format!(
                "You don't have permission to edit the lyrics of \"{}\".",
                song.title()
            ));
        }

        // `$song->lyrics = $request['lyrics']`: the cast stores the value as it came, so a
        // missing `lyrics` is a null the NOT NULL column refuses, as PHP's save fails; a
        // non-scalar fails the string binding the same way.
        let lyrics = arguments.get("lyrics").filter(|lyrics| !lyrics.is_null()).map_or_else(
            || Err(laravel::Error::msg("The lyrics must be a string.")),
            request::string,
        )?;

        let (mut model, row) = song.take_model();
        model.update().raw_lyrics(lyrics.clone()).await?;

        let song = row.with_model(model);
        self.parts.result.set(Outcome::UpdateLyrics {
            lyrics: song.lyrics(),
            song: Some(song.clone()),
        });

        Ok(format!(
            "Here are the lyrics for \"{}\" by {}.",
            song.title(),
            artist_name(&song)
        ))
    }
}

/// `$song->artist->name`, which reads as an empty string when the song has no artist row.
fn artist_name(song: &SongRow) -> String {
    song.artist
        .try_loaded()
        .and_then(|artist| artist.as_ref())
        .map(|artist| artist.name())
        .unwrap_or_default()
}
