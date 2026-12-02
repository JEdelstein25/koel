//! `UserResource` and `UserProspectResource`.

use serde_json::{Value, json};

use super::Fields;
use crate::models::User;
use crate::policies::UserPolicy;

/// `UserResource` of `user` for `current_user`. Only the current user sees their own
/// preferences, abilities, Subsonic API key, two-factor state and whether they have a password.
pub async fn user(user: &User, current_user: &User) -> laravel::Result<Value> {
    let is_current_user = user.id == current_user.id;
    let role = user.role().await?;

    let (preferences, abilities) = if is_current_user {
        (
            serde_json::to_value(user.decoded_preferences()?)?,
            json!(abilities(user).await?),
        )
    } else {
        (Value::Null, Value::Null)
    };

    let mut data = Fields::default();
    data.put("type", "users")
        .put("id", user.public_id.as_deref())
        .put("name", user.name.as_str())
        .put("email", user.email.as_str())
        .put("avatar", user.avatar_url())
        .put_when(is_current_user, "preferences", || preferences)
        .put("is_prospect", user.is_prospect())
        .put("sso_provider", user.sso_provider.as_deref())
        .put("sso_id", user.sso_id.as_deref())
        .put("is_admin", role == crate::models::Role::Admin)
        .put("role", role.as_str())
        .put_when(is_current_user, "abilities", || abilities)
        .put_when(is_current_user, "subsonic_api_key", || {
            json!(user.subsonic_api_key.as_deref())
        })
        .put_when(is_current_user, "two_factor", || json!(user.has_two_factor_enabled()))
        .put_when(is_current_user, "has_password", || {
            // PHP's `(bool) $user->password`.
            json!(
                user.password
                    .as_ref()
                    .is_some_and(|hash| crate::helpers::php::truthy(hash.as_ref()))
            )
        })
        .put(
            "permissions",
            json!({
                "edit": UserPolicy::update(current_user, user).await?,
                "delete": UserPolicy::destroy(current_user, user).await?,
            }),
        );

    Ok(data.into_value())
}

/// `UserProspectResource`: an invited user who hasn't accepted yet.
pub async fn user_prospect(user: &User) -> laravel::Result<Value> {
    let mut data = Fields::default();
    data.put("type", "users")
        .put("id", user.public_id.as_deref())
        .put("name", user.name.as_str())
        .put("email", user.email.as_str())
        .put("avatar", user.avatar_url())
        .put("role", user.role().await?.as_str())
        .put("is_prospect", user.is_prospect());

    Ok(data.into_value())
}

/// spatie's `getPermissionsViaRoles()->pluck('name')`: the names of the permissions the user's
/// roles grant, sorted by id, without the ones given to the user directly.
async fn abilities(user: &User) -> laravel::Result<Vec<String>> {
    let mut permissions = Vec::new();
    for role in user.roles().get().await? {
        permissions.extend(role.permissions().get().await?);
    }
    permissions.sort_by_key(|permission| permission.id);

    Ok(permissions.into_iter().map(|permission| permission.name).collect())
}
