use laravel::model::{BelongsTo, Changes, Draft, Faker, Hooks, IntoCreate, create, factory, model};
use laravel::time::civil::DateTime;

use super::{Song, UuidKey, fake};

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

/// database/factories/SongAnalysisFactory.php: an 800-point waveform.
#[factory(SongAnalysis)]
pub struct SongAnalysisFactory;

impl SongAnalysisFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<SongAnalysis> {
        let waveform: Vec<f64> = (0..800).map(|_| fake::float(fake, 0.0..=1.0, 3)).collect();

        create!(SongAnalysis {
            song: Song::factory(),
            loudness: fake::float(fake, -20.0..=-6.0, 1),
            true_peak: fake::float(fake, -3.0..=2.0, 1),
            waveform: serde_json::Value::from(waveform),
            ..
        })
    }
}

impl Hooks for SongAnalysis {
    async fn creating(analysis: &mut Draft<Self>) -> laravel::Result<()> {
        super::stamp_new(analysis, Self::created, Self::updated);

        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if !changes.has(Self::updated) {
            self.updated = Some(super::now());
        }

        Ok(())
    }
}
