use laravel::model::{BelongsTo, Changes, Draft, Hooks, model};
use laravel::prelude::*;
use laravel::time::civil::DateTime;
use serde::{Deserialize, Serialize};

use super::{UlidKey, User};

/// An embeddable widget a user made for a song, playlist, album, artist or their favorites.
#[model(hooks)]
pub struct Embed {
    pub id: UlidKey,
    pub user_id: i64,
    /// What it shows; none for the user's favorites.
    pub embeddable_id: Option<String>,
    pub embeddable_type: EmbeddableType,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[belongs_to]
    pub user: BelongsTo<User>,
}

impl Hooks for Embed {
    async fn creating(embed: &mut Draft<Self>) -> laravel::Result<()> {
        super::stamp_new(embed, Self::created, Self::updated);
        super::writing::<Self>();

        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if !changes.has(Self::updated) {
            self.updated = Some(super::now());
        }
        super::writing::<Self>();

        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum EmbeddableType {
    Playable,
    Playlist,
    Album,
    Artist,
    Favorites,
}
