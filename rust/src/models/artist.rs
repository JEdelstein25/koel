use laravel::model::{BelongsTo, Faker, HasMany, IntoCreate, create, factory, model};
use laravel::time::civil::DateTime;

use super::{Album, Song, UlidKey, User};
use crate::enums::Edition;
use crate::helpers::encoding::bom;
use crate::helpers::{TestableIdentifier, Ulid, html_entity_decode, php};

#[model(hooks, morph = "artist", searchable)]
pub struct Artist {
    pub id: UlidKey,
    pub user_id: Option<i64>,
    /// Read it through [`Artist::name`].
    #[column("name")]
    #[serde(rename = "name")]
    #[search]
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

    /// `Artist::getOrCreate`: the artist with this name, or a new one owned by `user_id`. Plus
    /// keeps artists per user, so there the lookup is by owner too; Community shares them.
    ///
    /// # Errors
    ///
    /// Fails when the database fails.
    pub async fn get_or_create(user_id: i64, name: &str, edition: Edition) -> laravel::Result<Self> {
        let name = Self::normalize_name(name);
        let mut query = Self::query().filter(Self::raw_name.eq(name.as_str()));
        if edition.is_plus() {
            query = query.filter(Self::user_id.eq(user_id));
        }

        if let Some(artist) = query.first().await? {
            return Ok(artist);
        }

        create!(Artist {
            user_id: Some(user_id),
            raw_name: name,
        })
        .await
    }

    /// `normalizeName`: without a BOM and surrounding whitespace, "Unknown Artist" when empty, and
    /// "Various Artists" for its common spellings.
    fn normalize_name(name: &str) -> String {
        let stripped = bom::strip(name.as_bytes());
        let stripped = String::from_utf8_lossy(&stripped);
        let name = Some(php::trim(&stripped))
            .filter(|name| php::truthy(name))
            .unwrap_or(Self::UNKNOWN_NAME);

        if matches!(name.to_lowercase().as_str(), "various artists" | "va") {
            Self::VARIOUS_NAME.to_owned()
        } else {
            name.to_owned()
        }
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
