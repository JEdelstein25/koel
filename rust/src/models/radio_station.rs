use laravel::model::{BelongsTo, Changes, Draft, Faker, Hooks, IntoCreate, create, factory, model};
use laravel::time::civil::DateTime;

use super::{UlidKey, User};
use crate::helpers::{TestableIdentifier, Ulid};

/// An internet radio station a user added, public or for themselves.
#[model(hooks, morph = "radio-station", searchable)]
pub struct RadioStation {
    pub id: UlidKey,
    pub user_id: i64,
    #[search]
    pub name: String,
    /// The stream's URL.
    pub url: String,
    pub logo: Option<String>,
    #[search]
    pub description: Option<String>,
    #[default]
    pub is_public: bool,
    pub homepage_url: Option<String>,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[belongs_to]
    pub user: BelongsTo<User>,
}

/// database/factories/RadioStationFactory.php: a private station.
#[factory(RadioStation)]
pub struct RadioStationFactory;

impl RadioStationFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<RadioStation> {
        create!(RadioStation {
            user: User::factory(),
            name: fake.company(),
            url: fake.url(),
            logo: format!("{}.webp", Ulid::generate()),
            description: fake.paragraph(),
            is_public: false,
            ..
        })
    }
}

impl Hooks for RadioStation {
    async fn creating(station: &mut Draft<Self>) -> laravel::Result<()> {
        super::stamp_new(station, Self::created, Self::updated);

        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if !changes.has(Self::updated) {
            self.updated = Some(super::now());
        }

        Ok(())
    }
}
