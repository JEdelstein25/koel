use laravel::model::{BelongsTo, Changes, Draft, Faker, Hooks, IntoCreate, create, factory, model};
use laravel::str::Uuid;
use laravel::time::civil::DateTime;

use super::{Song, User, UuidKey};
use crate::enums::SongStorageType;

/// An upload whose file a user already has, kept for them to resolve.
#[model(hooks)]
pub struct DuplicateUpload {
    pub id: Uuid,
    pub user_id: i64,
    pub existing_song_id: Option<UuidKey>,
    pub file_name: Option<String>,
    pub location: String,
    pub storage: SongStorageType,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[belongs_to]
    pub user: BelongsTo<User>,
    #[belongs_to(foreign_key = "existing_song_id")]
    pub existing_song: BelongsTo<Option<Song>>,
}

/// database/factories/DuplicateUploadFactory.php.
#[factory(DuplicateUpload)]
pub struct DuplicateUploadFactory;

impl DuplicateUploadFactory {
    fn definition(_: &mut Faker) -> impl IntoCreate<DuplicateUpload> {
        create!(DuplicateUpload {
            user: User::factory(),
            existing_song: Song::factory(),
            location: "/var/media/koel/some-file.mp3",
            storage: SongStorageType::Local,
            ..
        })
    }
}

impl Hooks for DuplicateUpload {
    async fn creating(upload: &mut Draft<Self>) -> laravel::Result<()> {
        super::stamp_new(upload, Self::created, Self::updated);

        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if !changes.has(Self::updated) {
            self.updated = Some(super::now());
        }

        Ok(())
    }
}
