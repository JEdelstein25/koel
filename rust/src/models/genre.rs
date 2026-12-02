use laravel::model::{BelongsToMany, Changes, Draft, Faker, Hooks, IntoCreate, create, factory, model};

use super::Song;
use crate::helpers::{TestableIdentifier, Ulid};

#[model(hooks, route_key = "public_id")]
pub struct Genre {
    pub id: i64,
    /// A lowercase ULID, set on create when it isn't given.
    pub public_id: String,
    pub name: String,

    #[belongs_to_many]
    pub songs: BelongsToMany<Song>,
}

impl Genre {
    /// The route key of songs without a genre.
    pub const NO_GENRE_PUBLIC_ID: &str = "no-genre";
    pub const NO_GENRE_NAME: &str = "";
}

/// database/factories/GenreFactory.php.
#[factory(Genre)]
pub struct GenreFactory;

impl GenreFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Genre> {
        create!(Genre {
            name: fake.unique().name(),
            ..
        })
    }
}

impl Hooks for Genre {
    async fn creating(genre: &mut Draft<Self>) -> laravel::Result<()> {
        if genre.get(Self::public_id).is_none() {
            genre.set(Self::public_id, Ulid::generate());
        }

        Ok(())
    }

    async fn updating(&mut self, _: &Changes<Self>) -> laravel::Result<()> {
        Ok(())
    }
}
