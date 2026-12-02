use laravel::model::{BelongsTo, Draft, Hooks, model};
use laravel::prelude::*;
use laravel::time::civil::DateTime;
use serde::{Deserialize, Serialize};

use super::User;

/// A user's favorite song, album, artist, podcast or radio station.
#[model(hooks)]
pub struct Favorite {
    pub id: i64,
    pub user_id: i64,
    pub favoriteable_id: String,
    #[default]
    pub favoriteable_type: FavoriteableType,
    #[default]
    pub position: i64,
    /// Set when the row is written, as PHP's `Favorite::booted` does; favorites have no
    /// `updated_at`.
    #[default]
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: DateTime,

    #[belongs_to]
    pub user: BelongsTo<User>,
}

impl Hooks for Favorite {
    async fn creating(favorite: &mut Draft<Self>) -> laravel::Result<()> {
        if favorite.get(Favorite::created).is_none() {
            favorite.set(Favorite::created, super::now());
        }
        super::writing::<Self>();

        Ok(())
    }
}

/// What a favorite or rating points at, stored as PHP's morph-map aliases.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
pub enum FavoriteableType {
    /// A song or a podcast episode.
    #[serde(rename = "playable")]
    Playable,
    #[serde(rename = "album")]
    Album,
    #[serde(rename = "artist")]
    Artist,
    #[serde(rename = "podcast")]
    Podcast,
    #[serde(rename = "radio-station")]
    RadioStation,
}
