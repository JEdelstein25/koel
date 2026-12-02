use laravel::model::{
    BelongsTo, BelongsToMany, Changes, Draft, Faker, HasMany, Hooks, IntoCreate, create, factory, model,
};
use laravel::time::civil::DateTime;

use super::{Playlist, User, UuidKey};

/// A user's folder of playlists, which may sit in another folder.
#[model(hooks, morph = "App\\Models\\PlaylistFolder")]
pub struct PlaylistFolder {
    pub id: UuidKey,
    pub name: String,
    pub user_id: i64,
    pub parent_id: Option<UuidKey>,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[belongs_to(foreign_key = "parent_id")]
    pub parent: BelongsTo<Option<PlaylistFolder>>,
    #[has_many(foreign_key = "parent_id")]
    pub subfolders: HasMany<PlaylistFolder>,
    #[belongs_to_many(
        table = "playlist_playlist_folder",
        foreign_join_key = "folder_id",
        related_join_key = "playlist_id"
    )]
    pub playlists: BelongsToMany<Playlist>,
    #[belongs_to]
    pub user: BelongsTo<User>,
}

/// database/factories/PlaylistFolderFactory.php.
#[factory(PlaylistFolder)]
pub struct PlaylistFolderFactory;

impl PlaylistFolderFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<PlaylistFolder> {
        create!(PlaylistFolder {
            user: User::factory(),
            name: fake.name(),
            ..
        })
    }
}

impl Hooks for PlaylistFolder {
    async fn creating(folder: &mut Draft<Self>) -> laravel::Result<()> {
        super::stamp_new(folder, Self::created, Self::updated);

        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if !changes.has(Self::updated) {
            self.updated = Some(super::now());
        }

        Ok(())
    }
}
