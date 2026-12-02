//! `FolderRepository`. The functions that list folders leave out the uploads folders of other
//! users, which `Folder::browsable_by` hides.

use laravel::db::{self, col};

use crate::helpers::simple_hash;
use crate::models::Folder;

fn path_to_hash(path: Option<&str>) -> String {
    simple_hash(path.map(|path| path.trim_matches('/')))
}

fn only_browsable(folders: Vec<Folder>, user_id: i64) -> Vec<Folder> {
    folders
        .into_iter()
        .filter(|folder| folder.browsable_by(user_id))
        .collect()
}

/// The folder's subfolders by path, or the root folders, that the user may browse.
pub async fn get_subfolders(folder: Option<&Folder>, user_id: i64) -> laravel::Result<Vec<Folder>> {
    let folders = match folder {
        Some(folder) => {
            Folder::query()
                .filter(col("parent_id").eq(folder.id.to_string()))
                .order_by("path")
                .get()
                .await?
        }
        None => Folder::query().filter(col("parent_id").is_null()).get().await?,
    };

    Ok(only_browsable(folders, user_id))
}

/// The folder at `path`, the media root when `path` is `None` or empty.
pub async fn find_by_path(path: Option<&str>) -> laravel::Result<Option<Folder>> {
    Folder::query().filter(col("hash").eq(path_to_hash(path))).first().await
}

pub async fn find_one_by_public_id(public_id: Option<&str>) -> laravel::Result<Option<Folder>> {
    match public_id.filter(|id| !id.is_empty()) {
        Some(id) => Folder::query().filter(col("id").eq(id)).first().await,
        None => Ok(None),
    }
}

/// The folders above `folder`, the outermost first, in one query.
pub async fn get_ancestors(folder: &Folder) -> laravel::Result<Vec<Folder>> {
    let path = folder.path.trim_matches('/');
    let mut segments: Vec<&str> = if path.is_empty() {
        Vec::new()
    } else {
        path.split('/').collect()
    };
    segments.pop();
    if segments.is_empty() {
        return Ok(Vec::new());
    }

    let ancestor_paths: Vec<String> = (1..=segments.len()).map(|count| segments[..count].join("/")).collect();
    let hashes: Vec<String> = ancestor_paths.iter().map(|path| path_to_hash(Some(path))).collect();
    let mut ancestors = Folder::query().filter(col("hash").is_in(hashes)).get().await?;
    ancestors.sort_by_key(|ancestor| ancestor_paths.iter().position(|path| *path == ancestor.path));

    Ok(ancestors)
}

/// The ids of the folders and every folder nested below them, the given ones first, then a level
/// at a time.
pub async fn get_ids_including_descendants(folder_ids: &[String]) -> laravel::Result<Vec<String>> {
    let mut all_ids = folder_ids.to_vec();
    let mut current_level = folder_ids.to_vec();

    while !current_level.is_empty() {
        current_level = db::table("folders")
            .filter(col("parent_id").is_in(current_level))
            .filter(col("id").is_not_in(all_ids.clone()))
            .pluck("id")
            .await?;
        all_ids.extend(current_level.iter().cloned());
    }

    Ok(all_ids)
}

/// The folders at `paths` that the user may browse.
pub async fn get_by_paths(paths: &[impl AsRef<str>], user_id: i64) -> laravel::Result<Vec<Folder>> {
    let hashes: Vec<String> = paths.iter().map(|path| path_to_hash(Some(path.as_ref()))).collect();
    let folders = Folder::query().filter(col("hash").is_in(hashes)).get().await?;

    Ok(only_browsable(folders, user_id))
}

/// The folders with `public_ids` that the user may browse.
pub async fn get_by_public_ids(public_ids: &[impl AsRef<str>], user_id: i64) -> laravel::Result<Vec<Folder>> {
    let ids: Vec<&str> = public_ids.iter().map(AsRef::as_ref).collect();
    let folders = Folder::query().filter(col("id").is_in(ids)).get().await?;

    Ok(only_browsable(folders, user_id))
}
