use laravel::model::{BelongsTo, Changes, Draft, Hooks, model};
use laravel::time::civil::DateTime;

use super::{JsonText, Song, User, UuidKey};

/// A user's play queue, kept so another device or session can pick it up.
#[model(hooks)]
pub struct QueueState {
    pub id: i64,
    pub user_id: i64,
    /// The queued songs' IDs, in order.
    pub song_ids: JsonText<Vec<String>>,
    pub current_song_id: Option<UuidKey>,
    /// Seconds into the current song.
    #[default]
    pub playback_position: i64,
    /// The client that changed the queue last.
    pub changed_by: Option<String>,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[belongs_to]
    pub user: BelongsTo<User>,
    #[belongs_to(foreign_key = "current_song_id")]
    pub current_song: BelongsTo<Option<Song>>,
}

impl Hooks for QueueState {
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
