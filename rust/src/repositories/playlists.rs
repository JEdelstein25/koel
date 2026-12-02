//! `PlaylistRepository`.

use std::collections::HashMap;

use laravel::db::{self, Builder, col};

use crate::models::Playlist;
use crate::queries::Viewer;

/// The ids of the playlists the viewer may open: the ones they own in the Community edition, and
/// also the ones they collaborate on in Plus.
fn accessible_by_user(viewer: &Viewer) -> Builder {
    db::table("playlists")
        .join(
            "playlist_user",
            col("playlist_user.playlist_id").eq(col("playlists.id")),
        )
        .filter(col("playlist_user.user_id").eq(viewer.user_id))
        .when(viewer.edition.is_community(), |query| {
            query.filter(col("playlist_user.role").eq("owner"))
        })
}

pub async fn get_all_accessible_by_user(viewer: &Viewer) -> laravel::Result<Vec<Playlist>> {
    Playlist::query()
        .filter(col("playlists.id").is_in(accessible_by_user(viewer).select(["playlists.id"])))
        .get()
        .await
}

/// An accessible playlist whose name contains `name`.
pub async fn search_accessible_by_name(name: &str, viewer: &Viewer) -> laravel::Result<Option<Playlist>> {
    accessible_by_user(viewer)
        .select(["playlists.*"])
        .filter(col("playlists.name").like(format!("%{name}%")))
        .first()
        .await
}

/// The positions in the playlist of those of `playable_ids` it holds, keyed by id.
pub async fn get_playable_positions_in_playlist(
    playlist: &Playlist,
    playable_ids: &[impl AsRef<str>],
) -> laravel::Result<HashMap<String, i64>> {
    let mut positions = HashMap::new();
    for chunk in playable_ids.chunks(1000) {
        let ids: Vec<&str> = chunk.iter().map(AsRef::as_ref).collect();
        let rows: Vec<(String, i64)> = db::table("playlist_song")
            .select(["song_id", "position"])
            .filter(col("playlist_id").eq(playlist.id.to_string()))
            .filter(col("song_id").is_in(ids))
            .get()
            .await?;
        positions.extend(rows);
    }

    Ok(positions)
}
