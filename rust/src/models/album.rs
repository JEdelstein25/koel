use laravel::model::{BelongsTo, Changes, Draft, HasMany, Hooks, model};
use laravel::time::civil::DateTime;

use super::{Artist, Song, UlidKey};
use crate::helpers::{html_entity_decode, php};

#[model(hooks, morph = "album")]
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
}

impl Hooks for Album {
    async fn creating(album: &mut Draft<Self>) -> laravel::Result<()> {
        super::stamp_new(album, Self::created, Self::updated);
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
