use laravel::model::{BelongsTo, Changes, Draft, Faker, Hooks, IntoCreate, create, factory, model};
use laravel::time::civil::DateTime;

use super::{Song, User, UuidKey};

/// How often, and when last, a user played a song.
#[model(hooks)]
pub struct Interaction {
    pub id: i64,
    pub user_id: i64,
    pub song_id: UuidKey,
    #[default]
    pub play_count: i64,
    pub last_played_at: Option<DateTime>,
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

/// database/factories/InteractionFactory.php.
#[factory(Interaction)]
pub struct InteractionFactory;

impl InteractionFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Interaction> {
        create!(Interaction {
            song: Song::factory(),
            user: User::factory(),
            play_count: fake.number(1..=1_000_000),
            last_played_at: super::now(),
            ..
        })
    }
}

impl Hooks for Interaction {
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
