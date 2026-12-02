use laravel::model::{BelongsToMany, Faker, IntoCreate, create, factory, model};

use super::Song;
use crate::helpers::php;

#[model(hooks, route_key = "public_id", searchable)]
pub struct Genre {
    pub id: i64,
    /// A lowercase ULID, set on create when it isn't given.
    pub public_id: String,
    #[search]
    pub name: String,

    #[belongs_to_many]
    pub songs: BelongsToMany<Song>,
}

impl Genre {
    /// The route key of songs without a genre.
    pub const NO_GENRE_PUBLIC_ID: &str = "no-genre";
    pub const NO_GENRE_NAME: &str = "";

    /// `Genre::get`: the genre with this name, created when there is none.
    ///
    /// # Errors
    ///
    /// Fails when the database fails.
    pub async fn get(name: &str) -> laravel::Result<Self> {
        let name = php::trim(name);

        if let Some(genre) = Self::query().filter(Self::name.eq(name)).first().await? {
            return Ok(genre);
        }

        create!(Genre { name, .. }).await
    }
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
