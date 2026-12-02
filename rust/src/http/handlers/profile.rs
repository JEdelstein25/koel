//! `ProfileController` and `UpdateUserPreferenceController`: the signed-in user's own profile and
//! preferences.

use laravel::http::Response;
use laravel::prelude::*;
use laravel::validation::Sometimes;
use serde_json::Value;

use crate::http::resources;
use crate::models::User;
use crate::rules::CustomizableUserPreference;
use crate::services::user_service::{self, ProfileUpdate};

/// `GET api/me`: the current user as `UserResource`, with the fields only they see.
pub async fn show(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    Ok(crate::http::php_json(&resources::user(&user, &user).await?))
}

/// `ProfileUpdateRequest`.
#[laravel::input]
#[validate(authenticated)]
pub struct UpdateProfile {
    #[validate(required)]
    name: String,
    #[validate(required, email, unique(User::email, ignore = user))]
    email: String,
    #[validate(starts_with("data:image/"))]
    avatar: Sometimes<Option<String>>,
}

/// `PUT api/me` (`#[DisabledInDemo(204)]`): updates the profile and answers with the user.
pub async fn update(
    Authenticated(user): Authenticated<User>,
    Valid(input): Valid<UpdateProfile>,
) -> laravel::Result<Response> {
    let data = ProfileUpdate {
        name: input.name,
        email: input.email,
        avatar: input.avatar.present().cloned(),
    };
    let user = user_service::update_own_profile(user, data).await?;

    Ok(crate::http::php_json(&resources::user(&user, &user).await?))
}

/// `UpdateUserPreferencesRequest`.
#[laravel::input]
#[validate(authenticated)]
pub struct UpdatePreference {
    #[validate(required, CustomizableUserPreference)]
    key: String,
    value: Option<Value>,
}

/// `PATCH api/me/preferences`: saves one preference.
pub async fn update_preference(
    Authenticated(mut user): Authenticated<User>,
    Valid(input): Valid<UpdatePreference>,
) -> laravel::Result<Response> {
    user_service::save_preference(&mut user, &input.key, input.value.unwrap_or(Value::Null)).await?;

    Ok(StatusCode::NO_CONTENT.into_response())
}
