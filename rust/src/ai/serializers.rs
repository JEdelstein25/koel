//! `App\Ai\Serializers`: the `data` of each outcome, as the twelve serializers render it. The
//! registry in PHP picks the first serializer whose `supports` matches the result's action; the
//! actions here match one variant each. `PodcastResultSerializer` comes with issue #144's podcast
//! tools, once there is a `PodcastResource` to render.
//!
//! The collections are arrays without a `data` wrapper, as a resource collection nested in
//! `AiController`'s response is. Relations load where PHP's models lazy-load them on access.

use laravel::model::ModelList;
use serde_json::{Value, json};

use crate::http::resources::{self, ResourceContext};
use crate::models::{Album, FavoriteableType, User};
use crate::queries::InUserContext;
use crate::repositories::songs::SongRow;
use crate::services::license;

use super::result::{AiAssistantResult, FavoriteEntities, Outcome};

/// `AiResultSerializerRegistry::serialize`: the outcome's `data`, `[]` without one.
///
/// # Errors
///
/// Fails when a query fails or the license can't resolve.
pub(super) async fn serialize(result: &AiAssistantResult, user: &User) -> laravel::Result<Value> {
    let context = ResourceContext::for_user(user, license::edition().await?).await?;

    match result.outcome() {
        Outcome::None => Ok(json!([])),
        // PlaySongsResultSerializer.
        Outcome::PlaySongs { songs, queue } => Ok(json!({
            "songs": song_values(songs, &context),
            "queue": queue,
        })),
        // SuggestSongsResultSerializer.
        Outcome::SuggestSongs { songs, list } => Ok(json!({
            "songs": song_values(songs, &context),
            "list": list,
        })),
        // ShowLyricsResultSerializer.
        Outcome::ShowLyrics { lyrics } => Ok(json!({ "lyrics": lyrics })),
        // UpdateLyricsResultSerializer.
        Outcome::UpdateLyrics { lyrics, song } => {
            let song = song.as_ref().map(|song| resources::song(song, &context));

            Ok(json!({ "lyrics": lyrics, "song": song }))
        }
        // UpdateAlbumResultSerializer.
        Outcome::UpdateAlbum { album } => {
            let mut albums = [album];
            albums.load(Album::artist).await?;
            let album = &albums[0];

            Ok(json!({ "album": resources::album(album, &context) }))
        }
        // UpdateArtistResultSerializer.
        Outcome::UpdateArtist { artist } => Ok(json!({ "artist": resources::artist(&artist, &context) })),
        // PlayEpisodeResultSerializer.
        Outcome::PlayEpisode { episode, position } => Ok(json!({
            "episode": resources::song(&episode, &context),
            "position": position,
        })),
        // PlaylistSongsResultSerializer.
        Outcome::PlaylistSongs { songs, playlist, .. } => Ok(json!({
            "songs": song_values(songs, &context),
            "playlist": resources::playlist(&playlist, user).await?,
        })),
        // SmartPlaylistResultSerializer.
        Outcome::SmartPlaylist { playlist } => Ok(json!({ "playlist": resources::playlist(&playlist, user).await? })),
        // RadioStationResultSerializer.
        Outcome::RadioStation { station, .. } => {
            Ok(json!({ "station": resources::radio_station(&station, user).await? }))
        }
        // FavoriteResultSerializer.
        Outcome::Favorite { kind, entities, .. } => match kind {
            FavoriteableType::Playable => Ok(json!({
                "type": "playable",
                "songs": song_values(favorite_songs(entities), &context),
            })),
            FavoriteableType::Album => {
                let mut albums = favorite_albums(entities);
                albums.load(Album::artist).await?;

                Ok(json!({
                    "type": "album",
                    "albums": albums.iter().map(|album| resources::album(album, &context)).collect::<Vec<_>>(),
                }))
            }
            FavoriteableType::Artist => Ok(json!({
                "type": "artist",
                "artists": favorite_artists(entities).iter().map(|artist| resources::artist(artist, &context)).collect::<Vec<_>>(),
            })),
            FavoriteableType::RadioStation => {
                let mut stations = Vec::new();
                for station in favorite_stations(entities) {
                    stations.push(resources::radio_station(&station, user).await?);
                }

                Ok(json!({ "type": "radio-station", "stations": stations }))
            }
            // No tool in this issue favorites a podcast, and there is no PodcastResource yet.
            FavoriteableType::Podcast => Ok(json!({ "type": "podcast" })),
        },
    }
}

/// `SongResource::collection`.
fn song_values(songs: Vec<SongRow>, context: &ResourceContext) -> Vec<Value> {
    songs.iter().map(|song| resources::song(song, context)).collect()
}

/// The favorite's songs.
fn favorite_songs(entities: FavoriteEntities) -> Vec<SongRow> {
    match entities {
        FavoriteEntities::Songs(songs) => songs,
        _ => Vec::new(),
    }
}

/// The favorite's albums.
fn favorite_albums(entities: FavoriteEntities) -> Vec<crate::models::Album> {
    match entities {
        FavoriteEntities::Albums(albums) => albums,
        _ => Vec::new(),
    }
}

/// The favorite's artists.
fn favorite_artists(entities: FavoriteEntities) -> Vec<crate::models::Artist> {
    match entities {
        FavoriteEntities::Artists(artists) => artists,
        _ => Vec::new(),
    }
}

/// The favorite's stations.
fn favorite_stations(entities: FavoriteEntities) -> Vec<InUserContext<crate::models::RadioStation>> {
    match entities {
        FavoriteEntities::Stations(stations) => stations,
        _ => Vec::new(),
    }
}
