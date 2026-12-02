use laravel::model::{BelongsTo, Changes, Draft, Faker, HasMany, Hooks, IntoCreate, create, factory, model};
use laravel::time::civil::DateTime;

use super::{Album, Song, UlidKey, User};
use crate::helpers::{TestableIdentifier, Ulid, html_entity_decode, php};

#[model(hooks, morph = "artist")]
pub struct Artist {
    pub id: UlidKey,
    pub user_id: Option<i64>,
    /// Read it through [`Artist::name`].
    #[column("name")]
    #[serde(rename = "name")]
    pub raw_name: String,
    pub image: Option<String>,
    pub mbid: Option<String>,
    pub description: Option<String>,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[belongs_to]
    pub user: BelongsTo<Option<User>>,
    #[has_many]
    pub albums: HasMany<Album>,
    #[has_many]
    pub songs: HasMany<Song>,
}

impl Artist {
    pub const UNKNOWN_NAME: &str = "Unknown Artist";
    pub const VARIOUS_NAME: &str = "Various Artists";

    /// The name with HTML entities decoded, which getID3 sometimes leaves in tags, or
    /// "Unknown Artist" when that's empty.
    pub fn name(&self) -> String {
        let name = html_entity_decode(&self.raw_name);

        if php::truthy(&name) {
            name
        } else {
            Self::UNKNOWN_NAME.to_owned()
        }
    }

    pub fn is_unknown(&self) -> bool {
        self.name() == Self::UNKNOWN_NAME
    }

    pub fn is_various(&self) -> bool {
        self.name() == Self::VARIOUS_NAME
    }

    pub fn is_standard(&self) -> bool {
        !self.is_unknown() && !self.is_various()
    }

    pub fn belongs_to_user(&self, user_id: i64) -> bool {
        self.user_id == Some(user_id)
    }
}

/// database/factories/ArtistFactory.php.
#[factory(Artist)]
pub struct ArtistFactory;

impl ArtistFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Artist> {
        create!(Artist {
            user: User::factory(),
            raw_name: fake.name(),
            image: format!("{}.jpg", Ulid::generate()),
            ..
        })
    }
}

impl Hooks for Artist {
    async fn creating(artist: &mut Draft<Self>) -> laravel::Result<()> {
        super::stamp_new(artist, Self::created, Self::updated);

        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if !changes.has(Self::updated) {
            self.updated = Some(super::now());
        }

        Ok(())
    }
}
