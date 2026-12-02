use laravel::model::{BelongsTo, Changes, Draft, Hooks, model};
use laravel::prelude::*;
use laravel::time::civil::DateTime;
use serde::{Deserialize, Serialize};

use super::{Playlist, User, UuidKey};

/// A user's part in a playlist: its owner, or a collaborator (the `playlist_user` pivot).
#[model(table = "playlist_user", hooks)]
pub struct PlaylistUser {
    pub id: i64,
    pub user_id: i64,
    pub playlist_id: UuidKey,
    #[default]
    pub role: PlaylistRole,
    /// The playlist's position among the user's playlists.
    #[default]
    pub position: i64,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[belongs_to]
    pub playlist: BelongsTo<Playlist>,
    #[belongs_to]
    pub user: BelongsTo<User>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum PlaylistRole {
    Owner,
    Collaborator,
}

impl Hooks for PlaylistUser {
    async fn creating(row: &mut Draft<Self>) -> laravel::Result<()> {
        super::stamp_new(row, Self::created, Self::updated);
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
