//! `SearchYouTubeController` and `UpdateYouTubeSettingsController`: the YouTube videos related to a
//! song, and the organization's YouTube API key.

use laravel::http::{Request, Response};
use laravel::prelude::*;
use serde_json::json;

use crate::http::errors::route_model_not_found;
use crate::models::{Organization, Permission, Song, User, UuidKey};
use crate::services::integrations::youtube;

/// `GET api/youtube/search/song/{song}?pageToken=`: YouTube's answer as it came, or `{}` (PHP's
/// `response()->json(null)`) without an API key or when the search fails.
pub async fn search(
    Authenticated(user): Authenticated<User>,
    Params(song_id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(song) = Song::find(UuidKey::new(song_id.clone())).await? else {
        return route_model_not_found(&request, "Song", &song_id);
    };
    let organization = Organization::find_or_fail(user.organization_id.clone()).await?;
    let page_token = crate::http::query_input(&request, "pageToken").unwrap_or_default();

    let videos = youtube::search_videos_related_to_song(&song, &organization, &page_token).await?;

    Ok(crate::http::php_json(&videos.unwrap_or_else(|| json!({}))))
}

#[laravel::input]
#[validate(authenticated)]
pub struct UpdateSettings {
    #[validate(max_length(500))]
    api_key: Option<String>,
}

/// `PUT api/settings/youtube`: saves the organization's key, or removes it when it's empty.
pub async fn update_settings(
    Authenticated(user): Authenticated<User>,
    Valid(input): Valid<UpdateSettings>,
) -> laravel::Result<Response> {
    if !user.has_permission_to(Permission::ManageSettings).await? {
        return Err(laravel::abort(403));
    }

    let organization = Organization::find_or_fail(user.organization_id.clone()).await?;
    youtube::update_api_key(&organization, input.api_key.as_deref()).await?;

    Ok(crate::http::php_json(&json!({
        "has_api_key": youtube::has_stored_api_key(&organization).await?,
        "enabled": youtube::enabled(&organization).await?,
    })))
}
