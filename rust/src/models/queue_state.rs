use laravel::model::{BelongsTo, Changes, Draft, Faker, Hooks, IntoCreate, create, factory, model};
use laravel::time::civil::DateTime;

use super::{JsonText, Later, Song, User, UuidKey};

/// A user's play queue, kept so another device or session can pick it up.
#[model(hooks)]
pub struct QueueState {
    pub id: i64,
    pub user_id: i64,
    /// The queued songs' IDs, in order: the list (or object) the client sent, as PHP's `array`
    /// cast stores it, so items may be other than text. `Null` when the text isn't JSON, such as
    /// the `''` MariaDB stores for a row inserted without it.
    pub song_ids: JsonText<serde_json::Value>,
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

/// database/factories/QueueStateFactory.php: three new songs, none playing.
#[factory(QueueState)]
pub struct QueueStateFactory;

impl QueueStateFactory {
    fn definition(_: &mut Faker) -> impl IntoCreate<QueueState> {
        let song_ids = Later::new(async {
            let songs = Song::factory().count(3).create().await?;
            Ok(JsonText(songs.into_iter().map(|song| song.id.to_string()).collect()))
        });

        create!(QueueState {
            user: User::factory(),
            song_ids,
            current_song_id: None::<UuidKey>,
            playback_position: 0,
            ..
        })
    }
}

impl Hooks for QueueState {
    async fn creating(row: &mut Draft<Self>) -> laravel::Result<()> {
        super::stamp_new(row, Self::created, Self::updated);

        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if !changes.has(Self::updated) {
            self.updated = Some(super::now());
        }

        Ok(())
    }
}
