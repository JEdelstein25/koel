use laravel::model::{BelongsTo, Changes, Draft, Hooks, model};
use laravel::time::civil::DateTime;

use super::{Playlist, Song, User, UuidKey};

/// A song in a playlist (the `playlist_song` pivot), added by `user_id`.
#[model(table = "playlist_song", hooks)]
pub struct PlaylistSong {
    pub id: i64,
    pub playlist_id: UuidKey,
    pub song_id: UuidKey,
    pub user_id: i64,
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
    pub song: BelongsTo<Song>,
    #[belongs_to]
    pub user: BelongsTo<User>,
}

impl Hooks for PlaylistSong {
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
