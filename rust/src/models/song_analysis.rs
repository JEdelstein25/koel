use laravel::model::{BelongsTo, Changes, Draft, Hooks, model};
use laravel::time::civil::DateTime;

use super::{Song, UuidKey};

/// A song's loudness and waveform, keyed by the song.
#[model(hooks, table = "song_analyses")]
pub struct SongAnalysis {
    #[key]
    pub song_id: UuidKey,
    pub loudness: f64,
    pub true_peak: f64,
    /// The JSON array PHP's `array` cast reads, kept as stored so whole floats such as `0.0` stay
    /// floats.
    pub waveform: serde_json::Value,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[belongs_to]
    pub song: BelongsTo<Song>,
}

impl Hooks for SongAnalysis {
    async fn creating(analysis: &mut Draft<Self>) -> laravel::Result<()> {
        super::stamp_new(analysis, Self::created, Self::updated);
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
