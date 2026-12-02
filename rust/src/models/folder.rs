use std::sync::LazyLock;

use laravel::model::{BelongsTo, Changes, Draft, Faker, HasMany, Hooks, IntoCreate, create, factory, model};
use regex::Regex;

use super::{Song, UuidKey};
use crate::helpers::{TestableIdentifier, Ulid, simple_hash};

/// A user's uploads folder, `__KOEL_UPLOADS_$<user id>__`, at the root of the media folder.
static UPLOADS_FOLDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^__KOEL_UPLOADS_\$(\d+)__$").expect("the uploads folder pattern is valid"));

/// A folder of the media library. Its songs and subfolders are ordered by path in PHP; order
/// queries on them by `path` too.
#[model(hooks)]
pub struct Folder {
    pub id: UuidKey,
    pub parent_id: Option<UuidKey>,
    pub path: String,
    /// `simple_hash` of the path, set on create when it isn't given.
    pub hash: Option<String>,

    #[belongs_to]
    pub parent: BelongsTo<Option<Folder>>,
    #[has_many(foreign_key = "parent_id")]
    pub subfolders: HasMany<Folder>,
    #[has_many]
    pub songs: HasMany<Song>,
}

impl Folder {
    /// The last segment of the path.
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or_default()
    }

    pub fn is_uploads_folder(&self) -> bool {
        self.parent_id.is_none() && UPLOADS_FOLDER.is_match(self.name())
    }

    /// The user whose uploads folder this is.
    pub fn uploader_id(&self) -> Option<i64> {
        if !self.is_uploads_folder() {
            return None;
        }

        UPLOADS_FOLDER
            .captures(self.name())
            .map(|captures| captures[1].parse().unwrap_or(i64::MAX))
    }

    pub fn browsable_by(&self, user_id: i64) -> bool {
        !self.is_uploads_folder() || self.uploader_id() == Some(user_id)
    }
}

/// database/factories/FolderFactory.php: a random two-level path.
#[factory(Folder)]
pub struct FolderFactory;

impl FolderFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Folder> {
        create!(Folder {
            path: format!("{}/{}", fake.alphanumeric(10), Ulid::generate()),
            ..
        })
    }
}

impl Hooks for Folder {
    async fn creating(folder: &mut Draft<Self>) -> laravel::Result<()> {
        if folder.get(Self::hash).is_none_or(Option::is_none) {
            let hash = simple_hash(folder.get(Self::path).map(String::as_str));
            folder.set(Self::hash, Some(hash));
        }

        Ok(())
    }

    async fn updating(&mut self, _: &Changes<Self>) -> laravel::Result<()> {
        Ok(())
    }
}
