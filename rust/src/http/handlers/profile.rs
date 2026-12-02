//! `ProfileController`: the signed-in user's own profile. `PUT api/me` stays in PHP for now.

use laravel::http::Response;
use laravel::prelude::*;

use crate::http::resources;
use crate::models::User;

/// `GET api/me`: the current user as `UserResource`, with the fields only they see.
pub async fn show(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    Ok(crate::http::php_json(&resources::user(&user, &user).await?))
}
