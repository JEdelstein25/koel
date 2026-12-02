//! `App\Services\ApplicationInformationService`: the latest koel release.

use laravel::cache;
use laravel::http::client::Client;
use laravel::prelude::*;
use serde_json::Value;

use crate::helpers::{cache_key, koel_version};

/// GitHub's list of koel's tags, newest first.
pub const TAGS_URL: &str = "https://api.github.com/repos/koel/koel/tags";

/// `getLatestVersionNumber`: the name of koel's newest tag on GitHub, or the running version when
/// GitHub can't be reached or answers with something else, kept a day.
pub async fn get_latest_version_number() -> laravel::Result<String> {
    cache::remember(&cache_key(&[&"latest version number"]), 1.day(), async || {
        Ok(fetch_latest_tag().await.unwrap_or_else(|| koel_version().to_owned()))
    })
    .await
}

/// PHP's `rescue(..., report: false)`: any failure, a non-2xx answer (Guzzle throws on those)
/// included, is no tag, unreported.
async fn fetch_latest_tag() -> Option<String> {
    let response = Client::new()
        .connect_timeout(3.seconds())
        .timeout(5.seconds())
        .get(TAGS_URL)
        .ensure_successful()
        .await
        .ok()?;
    let tags: Value = response.json().ok()?;

    tags.get(0)?.get("name")?.as_str().map(str::to_owned)
}
