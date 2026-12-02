//! `DuplicateUploadRepository`.

use laravel::db::col;
use laravel::model::ModelList;

use crate::models::{DuplicateUpload, now};

/// The user's duplicate uploads, with the songs they duplicate loaded.
pub async fn get_all_for_user(user_id: i64) -> laravel::Result<Vec<DuplicateUpload>> {
    let mut uploads = DuplicateUpload::query()
        .filter(col("user_id").eq(user_id))
        .get()
        .await?;
    uploads.load(DuplicateUpload::existing_song).await?;

    Ok(uploads)
}

pub async fn exists_at_location(location: &str) -> laravel::Result<bool> {
    DuplicateUpload::query()
        .filter(col("location").eq(location))
        .exists()
        .await
}

/// The duplicate uploads older than `days` days.
pub async fn get_stale_uploads(days: i64) -> laravel::Result<Vec<DuplicateUpload>> {
    let cutoff = now()
        .checked_sub(laravel::time::Span::new().days(days))
        .map_err(|error| laravel::Error::msg(error.to_string()))?;

    DuplicateUpload::query()
        .filter(col("created_at").lt(cutoff))
        .get()
        .await
}
