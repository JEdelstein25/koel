use laravel::model::{BelongsTo, Changes, Draft, Faker, Hooks, IntoCreate, create, factory, model};
use laravel::prelude::*;
use laravel::time::civil::DateTime;
use serde::{Deserialize, Serialize};

use super::{Later, Song, User};

/// A user's rating of a song, album, artist or podcast.
#[model(hooks)]
pub struct Rating {
    pub id: i64,
    pub user_id: i64,
    pub rateable_id: String,
    pub rateable_type: RateableType,
    pub rating: i64,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[belongs_to]
    pub user: BelongsTo<User>,
}

/// What a rating points at, stored as PHP's morph-map aliases.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum RateableType {
    /// A song or a podcast episode.
    Playable,
    Album,
    Artist,
    Podcast,
}

/// database/factories/RatingFactory.php: a new song, rated 1 to 5.
#[factory(Rating)]
pub struct RatingFactory;

impl RatingFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Rating> {
        create!(Rating {
            user: User::factory(),
            rateable_id: Later::new(async { Ok(Song::factory().create().await?.id.to_string()) }),
            rateable_type: RateableType::Playable,
            rating: fake.number(1..=5),
            ..
        })
    }
}

impl Hooks for Rating {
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

/// app/Models/Contracts/Rateable: a model users rate, keyed in `ratings` by its key and morph
/// alias.
pub trait Rateable {
    fn rateable_id(&self) -> &str;
    fn rateable_type(&self) -> RateableType;
}

macro_rules! rateable {
    ($model:ty, $kind:expr) => {
        impl Rateable for $model {
            fn rateable_id(&self) -> &str {
                self.id.as_str()
            }

            fn rateable_type(&self) -> RateableType {
                $kind
            }
        }
    };
}

rateable!(Song, RateableType::Playable);
rateable!(super::Album, RateableType::Album);
rateable!(super::Artist, RateableType::Artist);
rateable!(super::Podcast, RateableType::Podcast);
