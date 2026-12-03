//! `PlaylistRepository`.

use std::collections::{BTreeMap, HashMap};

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

/// How many playables each playlist has and their total length, of every owner (PHP's
/// `loadCount('playables')` and `loadSum('playables', 'length')`), by playlist id. Playlists
/// without playables are left out.
pub async fn get_playable_counts_and_lengths(ids: &[String]) -> laravel::Result<BTreeMap<String, (i64, f64)>> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }

    let rows: Vec<(String, i64, f64)> = db::table("playlist_song")
        .join("songs", col("songs.id").eq(col("playlist_song.song_id")))
        .select(["playlist_song.playlist_id"])
        .add_select([
            db::raw!("COUNT(*)").alias("playables_count"),
            db::raw!("COALESCE(SUM(songs.length), 0)").alias("playables_sum_length"),
        ])
        .filter(col("playlist_song.playlist_id").is_in(ids.to_vec()))
        .group_by(["playlist_song.playlist_id"])
        .get()
        .await?;

    Ok(rows
        .into_iter()
        .map(|(id, count, length)| (id, (count, length)))
        .collect())
}

/// The email of each playlist's owner (`$playlist->owner->email`, the `playlist_user` row with the
/// `owner` role), by playlist id.
pub async fn get_owner_emails(ids: &[String]) -> laravel::Result<HashMap<String, String>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }

    let rows: Vec<(String, String)> = db::table("playlist_user")
        .join("users", col("users.id").eq(col("playlist_user.user_id")))
        .select(["playlist_user.playlist_id", "users.email"])
        .filter(col("playlist_user.role").eq("owner"))
        .filter(col("playlist_user.playlist_id").is_in(ids.to_vec()))
        .get()
        .await?;

    Ok(rows.into_iter().collect())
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
