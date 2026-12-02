//! `PlaylistFolderRepository`.

use laravel::db::col;

use crate::models::PlaylistFolder;

pub async fn get_all_owned_by(user_id: i64) -> laravel::Result<Vec<PlaylistFolder>> {
    PlaylistFolder::query().filter(col("user_id").eq(user_id)).get().await
}
