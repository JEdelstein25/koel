//! app/Services/Playlist/PlaylistFolderService.php: a user's playlist folders, which may sit in
//! one another, and which of them holds each playlist. A playlist sits in at most one folder per
//! user, so its owner and each collaborator file it in folders of their own.

use laravel::db::{self, col};
use laravel::model::{create, update};
use laravel::validation::InvalidInput;

use crate::models::{Playlist, PlaylistFolder, User, UuidKey};
use crate::repositories::playlist_folders;

/// The changes `updateFolder` takes: each `Some` when the request sent the key (`parent_id`
/// possibly as `null`).
#[derive(Default)]
pub struct FolderChanges {
    pub name: Option<String>,
    pub parent_id: Option<Option<String>>,
}

/// `createFolder`: a folder of the user's, in `parent_id` when it's given and also theirs.
pub async fn create_folder(user: &User, name: &str, parent_id: Option<&str>) -> laravel::Result<PlaylistFolder> {
    let mut parent = None;

    if let Some(parent_id) = parent_id.filter(|id| !id.is_empty()) {
        // `findOne`, a lookup by key, so the database's collation decides as PHP's does.
        let found = PlaylistFolder::find(UuidKey::new(parent_id)).await?;
        ensure_parent_belongs_to_user(found.as_ref(), user.id)?;
        parent = found;
    }

    create!(PlaylistFolder {
        name: name,
        user_id: user.id,
        parent_id: parent.map(|parent| parent.id),
    })
    .await
}

/// `renameFolder`.
pub async fn rename_folder(folder: &mut PlaylistFolder, name: &str) -> laravel::Result<()> {
    update_folder(
        folder,
        FolderChanges {
            name: Some(name.to_owned()),
            ..FolderChanges::default()
        },
    )
    .await
}

/// `updateFolder`: renames the folder and moves it to another of its owner's folders, or to the
/// top level when `parent_id` is `null`, refusing a parent that would put it inside itself.
pub async fn update_folder(folder: &mut PlaylistFolder, changes: FolderChanges) -> laravel::Result<()> {
    let name = changes.name.unwrap_or_else(|| folder.name.clone());

    let Some(parent_id) = changes.parent_id else {
        return update!(folder { name: name }).await;
    };

    let parent_id = match parent_id {
        None => None,
        Some(parent_id) => {
            let folders = playlist_folders::get_all_owned_by(folder.user_id).await?;
            // PHP's `firstWhere('id', ..)` compares the text itself, not as the database would.
            let parent = folders.iter().find(|candidate| candidate.id.as_str() == parent_id);
            ensure_parent_belongs_to_user(parent, folder.user_id)?;
            let parent = parent.expect("the parent was just checked");

            if moving_folder_would_create_cycle(folder, parent, &folders) {
                let mut errors = InvalidInput::new();
                errors.add(
                    "parent_id",
                    "A playlist folder cannot be moved into itself or one of its descendants.",
                );
                return Err(errors.into());
            }

            Some(parent.id.clone())
        }
    };

    update!(folder {
        name: name,
        parent_id: parent_id
    })
    .await
}

/// `addPlaylistsToFolder`: files the playlists in the folder, taking each out of any other folder
/// of the folder's owner first.
pub async fn add_playlists_to_folder(folder: &PlaylistFolder, playlist_ids: &[String]) -> laravel::Result<()> {
    db::transaction(async |_| {
        if !playlist_ids.is_empty() {
            db::table("playlist_playlist_folder")
                .filter(col("playlist_id").is_in(playlist_ids.to_vec()))
                .filter(
                    col("folder_id").is_in(
                        db::table("playlist_folders")
                            .select(["id"])
                            .filter(col("user_id").eq(folder.user_id)),
                    ),
                )
                .delete()
                .await?;
        }

        let keys: Vec<UuidKey> = playlist_ids.iter().map(UuidKey::new).collect();
        folder.playlists().attach(keys).await?;

        Ok(())
    })
    .await
}

/// `movePlaylistsToRootLevel`: takes the playlists out of the folder.
pub async fn move_playlists_to_root_level(folder: &PlaylistFolder, playlist_ids: &[String]) -> laravel::Result<()> {
    if playlist_ids.is_empty() {
        return Ok(());
    }

    let keys: Vec<UuidKey> = playlist_ids.iter().map(UuidKey::new).collect();
    folder.playlists().detach(keys).await?;

    Ok(())
}

/// `getFolderForPlaylist`: the folder of the user's (the playlist's owner when `None`) that holds
/// the playlist.
pub async fn get_folder_for_playlist(
    playlist: &Playlist,
    user: Option<&User>,
) -> laravel::Result<Option<PlaylistFolder>> {
    let user_id = match user {
        Some(user) => user.id,
        None => {
            let owner: Option<i64> = db::table("playlist_user")
                .filter(col("playlist_id").eq(playlist.id.to_string()))
                .filter(col("role").eq("owner"))
                .value("user_id")
                .await?;
            let Some(owner) = owner else {
                return Ok(None);
            };
            owner
        }
    };

    playlist
        .folders()
        .query()
        .filter(col("playlist_folders.user_id").eq(user_id))
        .first()
        .await
}

/// `deleteFolder`. The database moves its subfolders to the top level and lets go of its
/// playlists (the foreign keys' `ON DELETE SET NULL` and `CASCADE`).
pub async fn delete_folder(folder: PlaylistFolder) -> laravel::Result<()> {
    folder.delete().await
}

fn moving_folder_would_create_cycle(
    folder: &PlaylistFolder,
    new_parent: &PlaylistFolder,
    folders: &[PlaylistFolder],
) -> bool {
    let mut ancestor = Some(new_parent);

    while let Some(current) = ancestor {
        if current.id == folder.id {
            return true;
        }

        ancestor = current
            .parent_id
            .as_ref()
            .and_then(|parent_id| folders.iter().find(|candidate| &candidate.id == parent_id));
    }

    false
}

fn ensure_parent_belongs_to_user(parent: Option<&PlaylistFolder>, user_id: i64) -> laravel::Result<()> {
    if parent.is_some_and(|parent| parent.user_id == user_id) {
        return Ok(());
    }

    let mut errors = InvalidInput::new();
    errors.add("parent_id", "The selected parent folder is invalid.");
    Err(errors.into())
}
