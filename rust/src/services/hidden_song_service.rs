//! app/Services/HiddenSongService.php: the songs a user hides from their library (Plus).

use laravel::db::{self, col};

use crate::models::{Song, User};

/// `$user->hiddenSongs()->syncWithoutDetaching(...)`: adds the songs the user hasn't hidden yet,
/// stamped now, and leaves the rest alone.
pub async fn hide_songs(songs: &[Song], user: &User) -> laravel::Result<()> {
    let ids: Vec<String> = songs.iter().map(|song| song.id.to_string()).collect();
    if ids.is_empty() {
        return Ok(());
    }

    let hidden: Vec<String> = hidden_by(user)
        .filter(col("song_id").is_in(ids.clone()))
        .pluck("song_id")
        .await?;

    let now = crate::models::now();
    for id in ids.iter().filter(|id| !hidden.contains(id)) {
        db::table("hidden_songs")
            .insert(db::values! {
                user_id: user.id,
                song_id: id.as_str(),
                created_at: now,
                updated_at: now,
            })
            .await?;
    }

    Ok(())
}

/// `$user->hiddenSongs()->detach(...)`.
pub async fn unhide_songs(songs: &[Song], user: &User) -> laravel::Result<()> {
    let ids: Vec<String> = songs.iter().map(|song| song.id.to_string()).collect();
    if ids.is_empty() {
        return Ok(());
    }

    hidden_by(user).filter(col("song_id").is_in(ids)).delete().await?;

    Ok(())
}

fn hidden_by(user: &User) -> db::Builder {
    db::table("hidden_songs").filter(col("user_id").eq(user.id))
}
