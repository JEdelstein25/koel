//! `PlaylistResource`.

use serde_json::{Value, json};

use super::{Fields, image_url, serialize_date};
use crate::models::{Playlist, User};
use crate::policies::PlaylistPolicy;
use crate::services::{playlist_folder_service, playlist_service};

/// `PlaylistResource` for `user`: the folder they filed it in, its owner, whether it's smart or
/// collaborative, its rules and what they may do with it.
pub async fn playlist(playlist: &Playlist, user: &User) -> laravel::Result<Value> {
    let folder = playlist_folder_service::get_folder_for_playlist(playlist, Some(user)).await?;
    let owner = playlist_service::owner_of(playlist).await?;

    let mut data = Fields::default();
    data.put("type", "playlists")
        .put("id", playlist.id.as_str())
        .put("name", playlist.name.as_str())
        .put("description", playlist.description.as_str())
        .put("folder_id", folder.as_ref().map(|folder| folder.id.as_str()))
        .put("user_id", owner.public_id.as_deref())
        .put("owner_id", owner.public_id.as_deref())
        .put("is_smart", playlist.is_smart())
        .put(
            "is_collaborative",
            playlist_service::is_playlist_collaborative(playlist).await?,
        )
        .put("rules", serde_json::to_value(&*playlist.rules)?)
        .put("cover", image_url(playlist.cover.as_deref()))
        .put("created_at", serialize_date(playlist.created))
        .put(
            "permissions",
            json!({
                "edit": PlaylistPolicy::edit(user, playlist).await?,
                "delete": PlaylistPolicy::delete(user, playlist).await?,
            }),
        );

    Ok(data.into_value())
}

/// `PlaylistResource` in an embed's payload (the `embeds.payload` route), which leaves out
/// everything about the viewer and the owner.
pub fn embedded_playlist(playlist: &Playlist) -> Value {
    json!({
        "type": "playlists",
        "id": playlist.id.as_str(),
        "name": playlist.name,
        "description": playlist.description,
        "cover": image_url(playlist.cover.as_deref()),
    })
}
