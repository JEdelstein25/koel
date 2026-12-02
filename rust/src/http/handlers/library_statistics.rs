//! `FetchLibraryStatisticsController`.

use laravel::http::Response;
use laravel::prelude::*;
use serde_json::Value;

use crate::http::resources::library_statistic;
use crate::models::User;
use crate::services::{library_statistics_service, license};

/// `GET api/me/library-statistics`: the figures of the user's library, as a bare array.
pub async fn index(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    let statistics = library_statistics_service::get_statistics(&user, license::edition().await?).await?;

    Ok(crate::http::php_json(&Value::Array(
        statistics.iter().map(library_statistic).collect(),
    )))
}
