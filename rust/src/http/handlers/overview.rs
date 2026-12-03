//! `FetchOverviewController`: `GET api/overview`, the home screen's lists.
//!
//! Every query gets the user and the edition explicitly, through a [`Viewer`]; PHP's repositories
//! fall back to `auth()->user()` internally, which the front door's other callers (Subsonic,
//! embeds, the AI tools) must not inherit.

use laravel::http::Response;
use laravel::prelude::*;
use serde_json::{Value, json};

use super::viewing;
use crate::config::koel::Koel;
use crate::enums::PlayableType;
use crate::http::php_json;
use crate::http::resources::{self, ResourceContext, load_album_relations};
use crate::models::{Album, User};
use crate::queries::InUserContext;
use crate::repositories::{albums, artists, podcasts, radio_stations, songs};

/// `GET api/overview`: most played, random, recently added and recently played songs, albums and
/// artists, plus the podcast and radio lists while their features are on.
pub async fn show(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    let (viewer, context) = viewing(&user).await?;
    let config = laravel::config();
    let koel = config.section::<Koel>();
    let (uses_podcasts, uses_radio) = (koel.podcasts_enabled, koel.radio_enabled);

    let recently_played = songs::get_recently_played(6, &viewer, Some(PlayableType::Song)).await?;
    let similar_seeds: Vec<_> = recently_played.iter().take(5).map(|row| row.model.clone()).collect();

    let recently_added_episodes = if uses_podcasts {
        songs::get_newest_episodes_for_user(6, &viewer).await?
    } else {
        Vec::new()
    };
    let recently_subscribed_podcasts = if uses_podcasts {
        podcasts::get_recently_subscribed_by_user(15, &viewer).await?
    } else {
        Vec::new()
    };
    let recently_added_radio_stations = if uses_radio {
        let mut items = Vec::new();
        for station in radio_stations::get_recently_added_for_user(15, &viewer).await? {
            items.push(resources::radio_station(&station, &user).await?);
        }
        items
    } else {
        Vec::new()
    };

    let most_played_albums = load_album_relations(albums::get_most_played(15, 0, &viewer).await?).await?;
    let random_albums = load_album_relations(albums::get_random(15, &viewer).await?).await?;
    let recently_added_albums = load_album_relations(albums::get_recently_added(15, 0, &viewer).await?).await?;

    Ok(php_json(&json!({
        "most_played_albums": album_collection(&most_played_albums, &context),
        "most_played_artists": artists::get_most_played(15, &viewer)
            .await?
            .iter()
            .map(|row| resources::artist(row, &context))
            .collect::<Vec<Value>>(),
        "most_played_songs": songs::get_most_played(6, &viewer, Some(PlayableType::Song))
            .await?
            .iter()
            .map(|row| resources::song(row, &context))
            .collect::<Vec<Value>>(),
        "random_albums": album_collection(&random_albums, &context),
        "random_artists": artists::get_random(15, &viewer)
            .await?
            .iter()
            .map(|row| resources::artist(row, &context))
            .collect::<Vec<Value>>(),
        "recently_added_albums": album_collection(&recently_added_albums, &context),
        "recently_added_artists": artists::get_recently_added(15, &viewer)
            .await?
            .iter()
            .map(|row| resources::artist(row, &context))
            .collect::<Vec<Value>>(),
        "recently_added_songs": songs::get_recently_added(6, &viewer)
            .await?
            .iter()
            .map(|row| resources::song(row, &context))
            .collect::<Vec<Value>>(),
        "recently_added_episodes": recently_added_episodes
            .iter()
            .map(|row| resources::song(row, &context))
            .collect::<Vec<Value>>(),
        "recently_subscribed_podcasts": recently_subscribed_podcasts
            .iter()
            .filter_map(|row| {
                let subscription = row.subscription.as_ref()?;
                Some(resources::podcast(&row.podcast, subscription))
            })
            .collect::<Vec<Value>>(),
        "recently_added_radio_stations": recently_added_radio_stations,
        "recently_played_songs": recently_played
            .iter()
            .map(|row| resources::song(row, &context))
            .collect::<Vec<Value>>(),
        "least_played_songs": songs::get_least_played(6, &viewer, Some(PlayableType::Song))
            .await?
            .iter()
            .map(|row| resources::song(row, &context))
            .collect::<Vec<Value>>(),
        "random_songs": songs::get_random(6, &viewer)
            .await?
            .iter()
            .map(|row| resources::song(row, &context))
            .collect::<Vec<Value>>(),
        "similar_songs": songs::get_similar_to_many(&similar_seeds, 6, &viewer)
            .await?
            .iter()
            .map(|row| resources::song(row, &context))
            .collect::<Vec<Value>>(),
    })))
}

/// A list of albums rendered as `AlbumResource`s, with the relations the resource reads loaded.
fn album_collection(rows: &[InUserContext<Album>], context: &ResourceContext) -> Vec<Value> {
    rows.iter().map(|row| resources::album(row, context)).collect()
}
