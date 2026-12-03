//! `DuplicateUploadRepository`.

use laravel::db::{self, Driver, col, expr};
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

/// `findOne`: the duplicate upload with this ID, or `None`. PHP's route binding (HasUuids'
/// `resolveRouteBindingQuery`) refuses an ID that fails `Str::isUuid` before it queries, so a
/// non-UUID ID is 404 on every engine; a valid one binds as text: MariaDB and SQLite compare it
/// with the char column (MariaDB case-insensitively), and PostgreSQL casts it to the column's
/// `uuid` type.
pub async fn find_one(id: &str) -> laravel::Result<Option<DuplicateUpload>> {
    if !is_uuid(id) {
        return Ok(None);
    }

    let id = match db::default_connection()?.driver() {
        Driver::Postgres => expr(db::raw!("CAST({id} AS uuid)")),
        _ => expr(id),
    };

    DuplicateUpload::query().filter(col("id").eq(id)).first().await
}

/// `Str::isUuid`: `8-4-4-4-12` hex digits in either case.
fn is_uuid(value: &str) -> bool {
    let groups: Vec<&str> = value.split('-').collect();

    groups.iter().map(|group| group.len()).eq([8, 4, 4, 4, 12])
        && groups
            .iter()
            .all(|group| group.bytes().all(|byte| byte.is_ascii_hexdigit()))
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
