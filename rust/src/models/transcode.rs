use laravel::model::{BelongsTo, Changes, Draft, Hooks, model};
use laravel::time::civil::DateTime;

use super::{Song, UuidKey};

/// A song transcoded to a bit rate, or its preview clip.
#[model(hooks)]
pub struct Transcode {
    pub id: UuidKey,
    pub song_id: UuidKey,
    pub location: String,
    pub bit_rate: i32,
    pub hash: String,
    #[default]
    pub is_preview: bool,
    pub file_size: Option<i64>,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[belongs_to]
    pub song: BelongsTo<Song>,
}

impl Hooks for Transcode {
    async fn creating(transcode: &mut Draft<Self>) -> laravel::Result<()> {
        super::stamp_new(transcode, Self::created, Self::updated);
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
