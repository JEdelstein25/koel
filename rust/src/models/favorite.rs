use laravel::model::{BelongsTo, Draft, Faker, Hooks, IntoCreate, create, factory, model};
use laravel::prelude::*;
use laravel::time::civil::DateTime;
use serde::{Deserialize, Serialize};

use super::{Later, Song, User};

/// A user's favorite song, album, artist, podcast or radio station.
#[model(hooks)]
pub struct Favorite {
    pub id: i64,
    pub user_id: i64,
    pub favoriteable_id: String,
    #[default]
    pub favoriteable_type: FavoriteableType,
    #[default]
    pub position: i64,
    /// Set when the row is written, as PHP's `Favorite::booted` does; favorites have no
    /// `updated_at`.
    #[default]
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: DateTime,

    #[belongs_to]
    pub user: BelongsTo<User>,
}

/// database/factories/FavoriteFactory.php: a new song.
#[factory(Favorite)]
pub struct FavoriteFactory;

impl FavoriteFactory {
    fn definition(_: &mut Faker) -> impl IntoCreate<Favorite> {
        create!(Favorite {
            user: User::factory(),
            favoriteable_type: FavoriteableType::Playable,
            favoriteable_id: Later::new(async { Ok(Song::factory().create().await?.id.to_string()) }),
            ..
        })
    }
}

impl Hooks for Favorite {
    async fn creating(favorite: &mut Draft<Self>) -> laravel::Result<()> {
        if favorite.get(Favorite::created).is_none() {
            favorite.set(Favorite::created, super::now());
        }

        Ok(())
    }
}

/// app/Models/Contracts/Favoriteable: a model users favorite, keyed in `favorites` by its key and
/// morph alias.
pub trait Favoriteable: Send + Sync {
    fn favoriteable_id(&self) -> &str;
    fn favoriteable_type(&self) -> FavoriteableType;
    /// The song, for the events PHP fires only for songs.
    fn as_song(&self) -> Option<&Song> {
        None
    }
}

impl Favoriteable for Song {
    fn favoriteable_id(&self) -> &str {
        self.id.as_str()
    }

    fn favoriteable_type(&self) -> FavoriteableType {
        FavoriteableType::Playable
    }

    fn as_song(&self) -> Option<&Song> {
        Some(self)
    }
}

macro_rules! favoriteable {
    ($model:ty, $kind:expr) => {
        impl Favoriteable for $model {
            fn favoriteable_id(&self) -> &str {
                self.id.as_str()
            }

            fn favoriteable_type(&self) -> FavoriteableType {
                $kind
            }
        }
    };
}

favoriteable!(super::Album, FavoriteableType::Album);
favoriteable!(super::Artist, FavoriteableType::Artist);
favoriteable!(super::Podcast, FavoriteableType::Podcast);
favoriteable!(super::RadioStation, FavoriteableType::RadioStation);

/// What a favorite or rating points at, stored as PHP's morph-map aliases.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
pub enum FavoriteableType {
    /// A song or a podcast episode.
    #[serde(rename = "playable")]
    Playable,
    #[serde(rename = "album")]
    Album,
    #[serde(rename = "artist")]
    Artist,
    #[serde(rename = "podcast")]
    Podcast,
    #[serde(rename = "radio-station")]
    RadioStation,
}
