//! `App\Services\MediaBrowser`: whether koel uses the media browser, what it shows of a folder,
//! and the folders of a scanned song.
//!
//! PHP's `clearCache` empties the folders and media path a scan remembers (static properties of
//! the scanning process). Nothing the browser routes read is cached: [`MediaBrowser`] lives for one
//! scan and the routes query the database, so they see folders PHP writes at once.

use std::collections::HashMap;

use laravel::db::col;
use laravel::model::{create, update};

use crate::config::koel::Koel;
use crate::enums::Edition;
use crate::helpers::simple_hash;
use crate::models::{Folder, Setting, Song, User, UuidKey, now};
use crate::repositories::folders;

/// `MediaBrowser::used()`: the browser is on (`MEDIA_BROWSER_ENABLED`) and koel runs as Plus.
pub fn used(edition: Edition) -> bool {
    laravel::config().section::<Koel>().media_browser_enabled && edition.is_plus()
}

/// `MediaBrowser::getSubfolderView`: a folder (or the media root), the folders above it and the
/// subfolders the user may browse, with the uploaders their uploads folders are named after.
pub struct SubfolderView {
    pub current: Option<Folder>,
    pub ancestors: Vec<Folder>,
    pub subfolders: Vec<Folder>,
    pub uploaders: HashMap<i64, User>,
}

impl SubfolderView {
    pub async fn of(folder: Option<Folder>, user_id: i64) -> laravel::Result<Self> {
        let ancestors = match &folder {
            Some(folder) => folders::get_ancestors(folder).await?,
            None => Vec::new(),
        };
        let subfolders = folders::get_subfolders(folder.as_ref(), user_id).await?;

        let uploader_ids: Vec<i64> = ancestors
            .iter()
            .chain(&subfolders)
            .chain(&folder)
            .filter_map(Folder::uploader_id)
            .collect();
        let uploaders = if uploader_ids.is_empty() {
            HashMap::new()
        } else {
            User::query()
                .filter(col("id").is_in(uploader_ids))
                .get()
                .await?
                .into_iter()
                .map(|user| (user.id, user))
                .collect()
        };

        Ok(Self {
            current: folder,
            ancestors,
            subfolders,
            uploaders,
        })
    }

    /// The user whose uploads folder `folder` is, if they still exist.
    pub fn uploader(&self, folder: &Folder) -> Option<&User> {
        folder.uploader_id().and_then(|id| self.uploaders.get(&id))
    }
}

/// Creates the folders a song's path names under the media path. The folders it found or created
/// and the media path are remembered, so a scan doesn't look them up for every song; PHP keeps
/// them in static properties, Rust in this value, which a scan keeps for its whole run.
#[derive(Clone, Debug, Default)]
pub struct MediaBrowser {
    folders: HashMap<String, Folder>,
    media_path: Option<String>,
}

impl MediaBrowser {
    /// Puts the song in the deepest folder of its path relative to the media path, creating the
    /// folders that don't exist: `<media>/foo/bar/baz.mp3` goes in `foo/bar`, inside `foo`. A song
    /// already in a folder, at the root of the media path, or outside it (logged) stays where it
    /// is.
    ///
    /// # Errors
    ///
    /// Fails when the song's storage has no folders, when the media path isn't set, or when the
    /// database fails.
    pub async fn maybe_create_folder_structure_for_song(&mut self, song: &mut Song) -> laravel::Result<()> {
        if !song.storage.supports_folder_structure_extraction() {
            return Err(laravel::Error::msg(
                "The media browser is not supported for the current storage driver.",
            ));
        }

        if song.folder_id.is_some() {
            return Ok(());
        }

        let media_path = match &self.media_path {
            Some(media_path) => media_path.clone(),
            None => {
                let media_path = Setting::get("media_path", None)
                    .await?
                    .and_then(|value| value.as_str().map(str::to_owned))
                    .filter(|path| crate::helpers::php::truthy(path))
                    .ok_or_else(|| laravel::Error::msg("Media path is not set."))?;
                self.media_path = Some(media_path.clone());
                media_path
            }
        };

        let prefix = format!("{}/", media_path.trim_end_matches('/'));
        if !song.path.starts_with(&prefix) {
            tracing::warn!(
                "Skipping folder structure for song {}: path {} is outside media_path {media_path}",
                song.id,
                song.path,
            );

            return Ok(());
        }

        // `Str::after($path, $mediaPath)`, then `pathinfo(PATHINFO_DIRNAME)`.
        let relative = song.path.split_once(media_path.as_str()).map_or("", |(_, after)| after);
        let directory = relative.rsplit_once('/').map_or(".", |(directory, _)| directory);

        let mut parent_id: Option<UuidKey> = None;
        let mut current_path = String::new();
        let mut folder = None;

        for segment in directory.trim_matches('/').split('/') {
            // PHP skips `""` and `"0"`, its falsy strings.
            if !crate::helpers::php::truthy(segment) {
                continue;
            }

            current_path = if current_path.is_empty() {
                segment.to_owned()
            } else {
                format!("{current_path}/{segment}")
            };

            let found = match self.folders.get(&current_path) {
                Some(folder) => folder.clone(),
                None => {
                    let hash = simple_hash(Some(&current_path));
                    let found = match Folder::query().filter(Folder::hash.eq(hash.as_str())).first().await? {
                        Some(folder) => folder,
                        None => {
                            create!(Folder {
                                hash: Some(hash),
                                parent_id: parent_id.clone(),
                                path: current_path.clone(),
                            })
                            .await?
                        }
                    };
                    self.folders.insert(current_path.clone(), found.clone());
                    found
                }
            };

            parent_id = Some(found.id.clone());
            folder = Some(found);
        }

        if let Some(folder) = folder {
            // PHP's save also writes `storage`, which its cast turns from NULL into '' once read,
            // as the check above reads it. Its audit lists `storage` only when that changed it.
            let stored_storage = laravel::db::query!("SELECT storage FROM songs WHERE id = {song.id}")
                .scalar::<Option<String>>()
                .await?
                .flatten();
            update!(Song::query().filter(Song::id.eq(song.id.clone())) {
                folder_id: Some(folder.id.clone()),
                storage: song.storage,
                updated: Some(now()),
            })
            .await?;

            let mut old = vec![("folder_id", serde_json::Value::Null)];
            let mut new = vec![("folder_id", serde_json::json!(folder.id.as_str()))];
            if stored_storage.is_none() {
                old.push(("storage", serde_json::Value::Null));
                new.push(("storage", serde_json::json!(song.storage.value())));
            }
            song.folder_id = Some(folder.id);
            crate::models::writes::audit_update(&*song, old, new).await?;
        }

        Ok(())
    }
}
