//! `UserRepository`.

use laravel::db::col;
use laravel::model::create;

use crate::models::{Organization, Role, User};
use crate::queries::users::where_role;

/// The default organization's oldest admin, created with the default credentials when it has none.
pub async fn get_or_create_first_admin() -> laravel::Result<User> {
    let organization = Organization::default_organization().await?;
    let admin = where_role(User::query(), &[Role::Admin])
        .filter(col("organization_id").eq(organization.id.as_str()))
        .oldest(User::created)
        .first()
        .await?;
    if let Some(admin) = admin {
        return Ok(admin);
    }

    let admin = create!(User {
        email: User::FIRST_ADMIN_EMAIL,
        name: User::FIRST_ADMIN_NAME,
        password: User::FIRST_ADMIN_PASSWORD,
        organization_id: organization.id,
    })
    .await?;
    admin.sync_role(Role::Admin).await?;

    Ok(admin)
}

/// The oldest admin of the user's organization other than the user.
pub async fn find_oldest_admin_other_than(user: &User) -> laravel::Result<Option<User>> {
    where_role(User::query(), &[Role::Admin])
        .filter(col("organization_id").eq(user.organization_id.as_str()))
        .filter(col("id").ne(user.id))
        .oldest(User::created)
        .first()
        .await
}

pub async fn find_one_by_email(email: &str) -> laravel::Result<Option<User>> {
    User::query().filter(col("email").eq(email)).first().await
}

pub async fn find_one_by_email_in_organization(email: &str, organization_id: &str) -> laravel::Result<Option<User>> {
    User::query()
        .filter(col("organization_id").eq(organization_id))
        .filter(col("email").eq(email))
        .first()
        .await
}

pub async fn get_all_in_organization(organization_id: &str) -> laravel::Result<Vec<User>> {
    User::query()
        .filter(col("organization_id").eq(organization_id))
        .get()
        .await
}

pub async fn find_one_by_subsonic_api_key_hash(hash: &str) -> laravel::Result<Option<User>> {
    User::query()
        .filter(col("subsonic_api_key_hash").eq(hash))
        .first()
        .await
}

/// The user signed in with this SSO account, or else the user with its email.
pub async fn find_one_by_sso(provider: &str, sso_id: &str, email: &str) -> laravel::Result<Option<User>> {
    let user = User::query()
        .filter(col("sso_id").eq(sso_id))
        .filter(col("sso_provider").eq(provider))
        .first()
        .await?;

    match user {
        Some(user) => Ok(Some(user)),
        None => find_one_by_email(email).await,
    }
}

/// The user, locked for update until the transaction ends.
pub async fn get_one_locked_for_update(id: i64) -> laravel::Result<User> {
    User::query().filter(col("id").eq(id)).lock_for_update().sole().await
}

pub async fn get_one_by_public_id(public_id: &str) -> laravel::Result<User> {
    User::query().filter(col("public_id").eq(public_id)).sole().await
}

pub async fn find_one_by_public_id(public_id: &str) -> laravel::Result<Option<User>> {
    User::query().filter(col("public_id").eq(public_id)).first().await
}
