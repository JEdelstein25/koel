//! Port of the parts of app/Services/UserService.php that a user changes on their own account:
//! their profile and their preferences.

use laravel::db;
use laravel::model::update;
use serde_json::Value;

use crate::media::image::{ImageStorage, ImageWritingConfig};
use crate::models::User;
use crate::repositories::users;
use crate::services::email_change_service;

/// `UserUpdateData` as the profile form sends it.
pub struct ProfileUpdate {
    pub name: String,
    pub email: String,
    /// `None` leaves the avatar alone, `Some(None)` removes it (falling back to the Gravatar), and
    /// `Some(Some(image))` stores the image data, or keeps an http(s) URL as it is.
    pub avatar: Option<Option<String>>,
}

/// `updateOwnProfile`: updates the user's name, avatar and email, except that a change of email
/// waits for a confirmation link when one is needed (see
/// [`email_change_service::requires_confirmation`]). Returns the user as the database now has it.
///
/// # Errors
///
/// Fails for a prospect (PHP's `UserProspectUpdateDeniedException`), when the avatar can't be
/// stored, or when the database, the cache or the mail queue fails.
pub async fn update_own_profile(mut user: User, data: ProfileUpdate) -> laravel::Result<User> {
    let email_change_requires_confirmation = email_change_service::requires_confirmation(&user, &data.email);

    if user.is_prospect() {
        return Err(laravel::Error::msg("A prospect user cannot be updated"));
    }

    let avatar = match data.avatar {
        None => None,
        Some(None) => Some(None),
        Some(Some(image)) => Some(Some(maybe_store_avatar(&image).await?)),
    };
    // SSO users keep the email their provider gave, and a confirmed change sets it later.
    let keep_email = user.sso_provider.is_some() || email_change_requires_confirmation;

    let mut update = user.update().name(data.name);
    if !keep_email {
        update = update.email(data.email.clone());
    }
    if let Some(avatar) = avatar {
        update = update.avatar(avatar);
    }
    update.await?;

    if email_change_requires_confirmation {
        email_change_service::request_change(&user, &data.email).await?;
    }

    user.refresh().await?;

    Ok(user)
}

/// `maybeStoreAvatar`: an http(s) URL as it is, or the image data stored at most 480 pixels wide,
/// as the stored file's name.
async fn maybe_store_avatar(avatar: &str) -> laravel::Result<String> {
    if avatar.starts_with("http://") || avatar.starts_with("https://") {
        return Ok(avatar.to_owned());
    }

    let config = ImageWritingConfig {
        max_width: 480,
        ..ImageWritingConfig::default()
    };

    laravel::resolve::<ImageStorage>()
        .await?
        .store_image(avatar, Some(config), None)
        .await
}

/// `savePreference`: sets one preference, cast and checked as PHP's preference class does.
///
/// # Errors
///
/// Fails when the value isn't valid for the preference, or the database fails.
pub async fn save_preference(user: &mut User, key: &str, value: Value) -> laravel::Result<()> {
    let key = key.to_owned();

    update_preferences(user, move |preferences| preferences.set(&key, value.clone())).await
}

/// `updatePreferences`: changes the preferences of the user's row locked for update, in a
/// transaction retried on deadlocks, so concurrent changes don't overwrite each other.
///
/// # Errors
///
/// Fails when `change` fails or the database fails.
pub async fn update_preferences<F>(user: &mut User, change: F) -> laravel::Result<()>
where
    F: Fn(crate::models::UserPreferences) -> laravel::Result<crate::models::UserPreferences> + Clone + Send + Sync,
{
    let id = user.id;
    let column = db::transaction_with_attempts(3, async |_| {
        let mut locked = users::get_one_locked_for_update(id).await?;
        let preferences = change.clone()(locked.decoded_preferences()?)?.to_column()?;
        update!(locked {
            preferences: preferences.clone()
        })
        .await?;

        Ok(preferences)
    })
    .await?;

    user.preferences = Some(column);

    Ok(())
}
