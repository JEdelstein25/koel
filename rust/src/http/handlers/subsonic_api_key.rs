//! `RegenerateSubsonicApiKeyController`: the signed-in user's Subsonic API key.

use laravel::http::Response;
use laravel::prelude::*;

use crate::http::resources;
use crate::models::User;
use crate::services::subsonic_auth;

/// `POST api/me/subsonic-api-key/regenerate`: a new key, then the refreshed user as
/// `UserResource`, which shows the current user their key.
pub async fn regenerate(Authenticated(mut user): Authenticated<User>) -> laravel::Result<Response> {
    subsonic_auth::regenerate_api_key(&mut user).await?;

    Ok(crate::http::php_json(&resources::user(&user, &user).await?))
}
