use laravel::model::{BelongsTo, Faker, HasMany, IntoCreate, create, factory, model};
use laravel::time::civil::DateTime;

use super::{Artist, Song, UlidKey, User, fake};
use crate::helpers::{TestableIdentifier, Ulid, html_entity_decode, php};

#[model(hooks, morph = "album", searchable(document = super::search::AlbumDocument))]
pub struct Album {
    pub id: UlidKey,
    pub user_id: Option<i64>,
    pub artist_id: Option<UlidKey>,
    pub artist_name: Option<String>,
    /// Read it through [`Album::name`].
    #[column("name")]
    #[serde(rename = "name")]
    pub raw_name: String,
    #[default]
    pub cover: Option<String>,
    pub small_cover: Option<String>,
    pub year: Option<i32>,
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
    #[belongs_to]
    pub artist: BelongsTo<Option<Artist>>,
    #[has_many]
    pub songs: HasMany<Song>,
}

impl Album {
    pub const UNKNOWN_NAME: &str = "Unknown Album";

    /// The name with HTML entities decoded, which getID3 sometimes leaves in tags.
    pub fn name(&self) -> String {
        html_entity_decode(&self.raw_name)
    }

    pub fn is_unknown(&self) -> bool {
        self.name() == Self::UNKNOWN_NAME
    }

    pub fn is_standard(&self) -> bool {
        !self.is_unknown()
    }

    /// `is_identifiable`: the album's artist when both the album and the artist are known, so
    /// online sources can look the album up; otherwise `None`.
    ///
    /// # Errors
    ///
    /// Fails when the artist can't be loaded.
    pub async fn identifiable_artist(&self) -> laravel::Result<Option<Artist>> {
        if self.is_unknown() {
            return Ok(None);
        }
        let artist = match self.artist.try_loaded() {
            Some(artist) => artist.clone(),
            None => self.artist().first().await?,
        };

        Ok(artist.filter(|artist| !artist.is_unknown()))
    }

    /// The cover's thumbnail file: `cover.jpg` has `cover_thumb.jpg`.
    pub fn thumbnail(&self) -> Option<String> {
        let cover = self.cover.as_deref().filter(|cover| php::truthy(cover))?;
        let before = cover.rsplit_once('.').map_or(cover, |(before, _)| before);
        let after = cover.rsplit_once('.').map_or(cover, |(_, after)| after);

        Some(format!("{before}_thumb.{after}"))
    }

    pub fn belongs_to_user(&self, user_id: i64) -> bool {
        self.user_id == Some(user_id)
    }

    /// `Album::getOrCreate`: the artist's album with this name, or a new one owned by the artist's
    /// owner. An empty name is "Unknown Album".
    ///
    /// # Errors
    ///
    /// Fails when the database fails.
    pub async fn get_or_create(artist: &Artist, name: &str) -> laravel::Result<Self> {
        let name = Some(php::trim(name))
            .filter(|name| php::truthy(name))
            .unwrap_or(Self::UNKNOWN_NAME);
        let artist_name = artist.name();
        let query = Self::query().filter(
            Self::artist_id.eq(artist.id.clone())
                & Self::artist_name.eq(artist_name.as_str())
                & Self::raw_name.eq(name),
        );
        let query = match artist.user_id {
            Some(user_id) => query.filter(Self::user_id.eq(user_id)),
            None => query.filter(Self::user_id.is_null()),
        };

        if let Some(album) = query.first().await? {
            return Ok(album);
        }

        create!(Album {
            user_id: artist.user_id,
            artist: artist,
            artist_name: Some(artist_name),
            raw_name: name,
        })
        .await
    }
}

/// database/factories/AlbumFactory.php. `artist_name` is the artist's name unless the create sets
/// it; the `creating` hook fills it.
#[factory(Album)]
pub struct AlbumFactory;

impl AlbumFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Album> {
        create!(Album {
            user: User::factory(),
            artist: Artist::factory(),
            raw_name: fake::color_name(fake),
            cover: format!("{}.jpg", Ulid::generate()),
            year: fake::year(fake),
            ..
        })
    }
}
