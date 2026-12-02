use laravel::model::{BelongsTo, Changes, Draft, Hooks, model};
use laravel::time::civil::DateTime;

use super::{Song, User, UuidKey};

/// A song a user has hidden from their library.
#[model(hooks)]
pub struct HiddenSong {
    pub id: i64,
    pub user_id: i64,
    pub song_id: UuidKey,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[belongs_to]
    pub user: BelongsTo<User>,
    #[belongs_to]
    pub song: BelongsTo<Song>,
}

impl Hooks for HiddenSong {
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
