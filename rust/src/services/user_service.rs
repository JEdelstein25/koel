//! Port of app/Services/UserService.php: creating users, updating another user, and what a user
//! changes on their own account: their profile and their preferences, the users SSO signs in,
//! and deleting users.

use std::fmt;

use laravel::db;
use laravel::model::update;
use serde_json::Value;

use crate::config::koel::Koel;
use crate::jobs::{self, DeleteUser};
use crate::media::image::{ImageStorage, ImageWritingConfig};
use crate::models::{Organization, Role, User, now};
use crate::repositories::users;
use crate::services::{
    email_change_service, library_manager, license, organization_service, personal_data, podcast_service,
    radio_service, security_notice_service, song_service, token_manager,
};

/// `UserCreateData`. A blank password is no password, as in PHP.
pub struct UserCreateData {
    pub name: String,
    pub email: String,
    pub password: Option<String>,
    pub role: Role,
}

/// `UserUpdateData`. A blank password keeps the current one.
pub struct UserUpdateData {
    pub name: String,
    pub email: String,
    pub password: Option<String>,
    pub role: Option<Role>,
}

/// PHP's `UserProspectUpdateDeniedException`: an invited user who hasn't accepted can't be updated.
#[derive(Debug)]
pub struct UserProspectUpdateDenied;

impl fmt::Display for UserProspectUpdateDenied {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Cannot update a user prospect.")
    }
}

impl std::error::Error for UserProspectUpdateDenied {}

/// Creates a user in the organization with the role, and makes them its owner when it has none
/// (PHP's `createUser`, with the organization `OrganizationService::getCurrentOrganization()`
/// gives). The `creating` hook gives them a public ID and a Subsonic API key.
pub async fn create_user(data: UserCreateData, organization: Organization) -> laravel::Result<User> {
    insert_user(data, organization, None).await
}

/// `SsoUser`: the account an SSO provider (`Google`, `OpenID Connect` or `Reverse Proxy`) signed
/// in.
pub struct SsoUser {
    pub provider: String,
    pub id: String,
    pub email: String,
    pub name: String,
    /// An http(s) URL or image data.
    pub avatar: Option<String>,
}

/// `createOrUpdateUserFromSso`: the user with this SSO account, or else with its email, now
/// linked to the account (an invited user accepts the invitation under the provider's name, and an
/// avatar the user didn't upload becomes the provider's); without one, a new user in the default
/// organization with `SSO_DEFAULT_ROLE`.
///
/// # Errors
///
/// Fails when the role isn't available in this edition, the avatar can't be stored, or the
/// database fails.
pub async fn create_or_update_user_from_sso(sso: SsoUser) -> laravel::Result<User> {
    if let Some(mut user) = users::find_one_by_sso(&sso.provider, &sso.id, &sso.email).await? {
        let avatar = if user.has_custom_avatar() {
            user.avatar.clone()
        } else {
            sso.avatar
        };

        if user.is_prospect() {
            update!(user {
                name: sso.name,
                invitation_token: None::<String>,
                invitation_accepted_at: Some(crate::models::now()),
                avatar: avatar,
                sso_id: Some(sso.id),
                sso_provider: Some(sso.provider),
            })
            .await?;
        } else {
            update!(user {
                avatar: avatar,
                sso_id: Some(sso.id),
                sso_provider: Some(sso.provider),
            })
            .await?;
        }

        return Ok(user);
    }

    let role = laravel::config().section::<Koel>().sso_default_role.parse()?;
    let data = UserCreateData {
        name: sso.name.clone(),
        email: sso.email.clone(),
        password: None,
        role,
    };

    insert_user(data, organization_service::current_organization(None).await?, Some(sso)).await
}

async fn insert_user(
    data: UserCreateData,
    mut organization: Organization,
    sso: Option<SsoUser>,
) -> laravel::Result<User> {
    data.role.assert_available(license::edition().await?)?;

    let mut create = User::create()
        .name(data.name)
        .email(data.email)
        .organization_id(organization.id.clone());
    if let Some(password) = data.password.filter(|password| !password.is_empty()) {
        create = create.password(password);
    }
    if let Some(sso) = sso {
        if let Some(avatar) = sso.avatar.filter(|avatar| !avatar.is_empty()) {
            create = create.avatar(maybe_store_avatar(&avatar).await?);
        }
        create = create.sso_id(sso.id).sso_provider(sso.provider);
    }
    let user = create.await?;

    organization.claim_ownership(&user).await?;
    user.sync_role(data.role).await?;

    Ok(user)
}

/// Updates another user (PHP's `updateUser`): a new password revokes their tokens and tells them
/// by mail, and a new email tells both addresses. Returns the user as stored, with fresh roles.
pub async fn update_user(mut user: User, data: UserUpdateData) -> laravel::Result<User> {
    if user.is_prospect() {
        return Err(UserProspectUpdateDenied.into());
    }
    if let Some(role) = data.role {
        role.assert_available(license::edition().await?)?;
    }

    let previous_email = user.email.clone();
    let password = data
        .password
        .filter(|password| !password.is_empty())
        .filter(|_| user.sso_provider.as_deref() != Some("Reverse Proxy"));
    let password_changed = password.is_some();
    // An SSO provider owns the email of the users it signs in.
    let keeps_email = user.sso_provider.is_some();

    let mut update = user.update().name(data.name);
    if !keeps_email {
        update = update.email(data.email);
    }
    if let Some(password) = password {
        update = update.password(password);
    }
    update.await?;

    if password_changed {
        security_notice_service::notify_password_changed(&user).await;
    }
    if let Some(role) = data.role
        && user.role().await? != role
    {
        user.sync_role(role).await?;
    }

    if password_changed {
        token_manager::destroy_tokens(&user).await?;
    }
    if user.email != previous_email {
        email_change_service::notify_change(&user, &previous_email).await?;
    }

    User::with_acl(User::query()).filter(User::id.eq(user.id)).sole().await
}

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

/// `scheduleUserDeletion`: marks the user as pending deletion, which locks them out at once,
/// revokes their tokens, and hands the deletion to [`DeleteUser`] (queued, or run now as koel's
/// `Dispatcher` does when nothing would broadcast the result).
///
/// # Errors
///
/// Fails when the database fails, the job can't be queued, or, run now, the deletion fails.
pub async fn schedule_user_deletion(mut user: User) -> laravel::Result<()> {
    user.update().deletion_requested_at(Some(now())).await?;
    token_manager::destroy_tokens(&user).await?;

    jobs::dispatch(DeleteUser { user_id: user.id }).await
}

/// `deleteUser`: deletes the user with what `UserObserver::deleting` cleans up first, in its order
/// and in one transaction: their scanned library goes to another admin, then their songs (and
/// files), playlists, favorites and other personal data, radio stations and podcast
/// subscriptions, their roles and direct permissions (spatie's `deleting` hooks), then the row,
/// whose write hook deletes the avatar file. The row's foreign keys cascade to the rest.
///
/// Unlike PHP, deleting a user with favorites succeeds: PHP never deletes them, so their
/// non-cascading foreign key fails PHP's delete (Jesse's approved difference, #183).
///
/// # Errors
///
/// Fails when the database fails or a file deletion job can't be queued; nothing is deleted then,
/// except files a job run inline already removed.
pub async fn delete_user(user: User) -> laravel::Result<()> {
    let edition = license::edition().await?;

    // Boxed: the cleanup steps make a future too large for a thread's stack in debug builds.
    Box::pin(db::transaction(async |_| {
        library_manager::hand_over_scanned_library_of_user(&user, edition).await?;
        song_service::delete_songs_by_user(&user).await?;
        personal_data::delete_personal_data_for_user(&user).await?;
        radio_service::delete_radio_stations_by_user(&user).await?;
        podcast_service::unsubscribe_user_from_all_podcasts(&user).await?;

        user.roles().sync(Vec::<i64>::new()).await?;
        user.permissions().sync(Vec::<i64>::new()).await?;

        user.clone().delete().await
    }))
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
