//! Roles, permissions and the user, license, passkey and theme policies: the role and policy parts
//! of tests/Feature/UserTest.php, tests/Feature/KoelPlus/UserTest.php,
//! tests/Feature/KoelPlus/GuestTest.php, tests/Unit/Models/UserTest.php,
//! tests/Unit/KoelPlus/Models/UserTest.php and tests/Unit/Policies/UserPolicyTest.php, checked on
//! the policies the routes will authorize with. A role Rust assigns shows in PHP's `GET /api/users`
//! (where PHP is present).

use std::path::Path;
use std::sync::Arc;

use app::enums::Edition;
use app::models::{Organization, Passkey, Permission, Role, Theme, User, UserPreferences};
use app::policies::{LicensePolicy, PasskeyPolicy, ThemePolicy, UserPolicy};
use app::services::license::{self, LicenseStatus};
use app::testing::SharedDatabase;
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use serde_json::{Value, json};

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

#[test]
fn roles_offered_and_described_per_edition() {
    use Edition::{Community, Plus};

    assert_eq!(Role::all_available(Community), [Role::Admin, Role::User]);
    assert_eq!(
        Role::all_available(Plus),
        [Role::Admin, Role::Manager, Role::User, Role::Guest]
    );
    assert!(Role::Manager.assert_available(Plus).is_ok());
    assert_eq!(
        Role::Manager.assert_available(Community).unwrap_err().to_string(),
        "This feature is only available in Koel Plus."
    );
    assert!(Role::Guest.assert_available(Community).is_err());

    assert_eq!(
        Role::User.to_array(Community),
        json!({
            "id": "user",
            "label": "User",
            "level": 1,
            "is_default": true,
            "description": "Users can play music and manage their own playlists.",
        })
    );
    assert_eq!(
        Role::User.to_array(Plus)["description"],
        "Users can upload and manage their own music."
    );
    assert_eq!(
        Role::Manager.to_array(Community),
        json!({
            "id": "manager",
            "label": "Manager",
            "level": 2,
            "is_default": false,
            "description": "Managers can manage users, upload musics, and perform other management tasks.",
        })
    );
    assert_eq!(
        Role::Manager.description(Plus),
        "Managers can manage users and perform other management tasks."
    );
    for edition in [Community, Plus] {
        assert_eq!(
            Role::Admin.to_array(edition)["description"],
            "Admins can manage everything."
        );
        assert_eq!(
            Role::Guest.to_array(edition),
            json!({
                "id": "guest",
                "label": "Guest",
                "level": 0,
                "is_default": false,
                "description": "Guests can only play music shared by others; they cannot upload or manage their own library.",
            })
        );
    }

    // A role manages its own level and those below, never above.
    assert!(Role::Manager.can_manage(Role::Manager));
    assert!(Role::Manager.can_manage(Role::Guest));
    assert!(!Role::Manager.can_manage(Role::Admin));
    assert!(!Role::Guest.can_manage(Role::User));
}

#[laravel::test]
async fn the_edition_defaults_to_community_until_a_license_status_is_registered(
    app: Application,
) -> laravel::Result<()> {
    assert_eq!(license::edition().await?, Edition::Community);
    plus(&app);
    assert_eq!(license::edition().await?, Edition::Plus);

    Ok(())
}

#[laravel::test]
async fn assignable_roles_are_the_available_ones_a_user_can_manage(_app: Application) -> laravel::Result<()> {
    let admin = User::factory().admin().create().await?;
    let manager = User::factory().manager().create().await?;
    let user = User::factory().create().await?;

    // Community: managers and guests aren't offered.
    assert_eq!(
        admin.assignable_roles(Edition::Community).await?,
        [Role::User, Role::Admin]
    );
    assert_eq!(manager.assignable_roles(Edition::Community).await?, [Role::User]);
    assert_eq!(user.assignable_roles(Edition::Community).await?, []);

    // Plus: every role up to the user's own, lowest first.
    assert_eq!(
        admin.assignable_roles(Edition::Plus).await?,
        [Role::Guest, Role::User, Role::Manager, Role::Admin]
    );
    assert_eq!(
        manager.assignable_roles(Edition::Plus).await?,
        [Role::Guest, Role::User, Role::Manager]
    );

    Ok(())
}

#[laravel::test]
async fn managing_users(_app: Application) -> laravel::Result<()> {
    let admin = User::factory().admin().create().await?;
    let other_admin = User::factory().admin().create().await?;
    let manager = User::factory().manager().create().await?;
    let other_manager = User::factory().manager().create().await?;
    let user = User::factory().create().await?;
    let guest = User::factory().guest().create().await?;
    let organization = Organization::factory().create().await?;
    let outsider = User::factory().for_(User::organization, &organization).create().await?;

    // nonAdminCannotCreateUser, adminCreatesUser: creating and listing take `manage`.
    assert!(admin.can(UserPolicy::manage, ()).await?);
    assert!(manager.can(UserPolicy::manage, ()).await?);
    assert!(!user.can(UserPolicy::manage, ()).await?);
    assert!(!guest.can(UserPolicy::manage, ()).await?);

    // adminUpdatesUser, adminDeletesUser, and the listing's edit and delete permissions.
    for target in [&other_admin, &manager, &user, &guest] {
        assert!(
            admin.can(UserPolicy::update, target).await?,
            "admin updates {}",
            target.email
        );
        assert!(
            admin.can(UserPolicy::destroy, target).await?,
            "admin deletes {}",
            target.email
        );
    }

    // selfUpdateNotAllowed, selfDeletionNotAllowed, listingDeniesEditAndDeletePermissionsForSelf:
    // being an admin doesn't override the policy.
    assert!(!admin.can(UserPolicy::update, &admin).await?);
    assert!(!admin.can(UserPolicy::destroy, &admin).await?);

    // creatingUsersWithHigherRoleIsNotAllowed: a manager can't touch an admin...
    assert!(!manager.can(UserPolicy::update, &admin).await?);
    assert!(!manager.can(UserPolicy::destroy, &admin).await?);
    // ...but may update another manager (privilegeEscalationIsForbiddenWhenUpdating then fails
    // on the role, which a manager can't raise to admin).
    assert!(manager.can(UserPolicy::update, &other_manager).await?);
    assert!(manager.can(UserPolicy::destroy, &user).await?);
    assert!(!manager.role().await?.can_manage(Role::Admin));

    // adminCannotUpdateUserOfAnotherOrganization, adminCannotDeleteUserOfAnotherOrganization.
    assert!(!admin.can(UserPolicy::update, &outsider).await?);
    assert!(!admin.can(UserPolicy::destroy, &outsider).await?);

    // Without the permission, nobody.
    assert!(!user.can(UserPolicy::update, &guest).await?);
    assert!(!user.can(UserPolicy::destroy, &guest).await?);

    Ok(())
}

#[laravel::test]
async fn a_role_change_takes_effect_at_once(_app: Application) -> laravel::Result<()> {
    let admin = User::factory().admin().create().await?;
    let user = User::factory().create().await?;

    user.sync_role(Role::Admin).await?;
    assert_eq!(user.role().await?, Role::Admin);
    assert!(user.has_permission_to(Permission::ManageSettings).await?);
    assert!(!user.can(UserPolicy::destroy, &user).await?);

    user.sync_role(Role::Guest).await?;
    assert_eq!(user.role_names().await?, ["guest"]);
    assert!(!user.has_permission_to(Permission::ManageSongs).await?);
    assert!(admin.can(UserPolicy::update, &user).await?);

    Ok(())
}

#[laravel::test]
async fn embedding_favorites(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let other = User::factory().create().await?;
    let admin = User::factory().admin().create().await?;
    let guest = User::factory().guest().create().await?;

    // UserPolicyTest::cannotEmbedAnotherUsersFavorites.
    assert!(!user.can(UserPolicy::embed, &other).await?);
    assert!(!admin.can(UserPolicy::embed, &other).await?);
    assert!(user.can(UserPolicy::embed, &user).await?);
    assert!(!guest.can(UserPolicy::embed, &guest).await?);

    Ok(())
}

#[laravel::test]
async fn uploading_in_community(_app: Application) -> laravel::Result<()> {
    assert!(
        User::factory()
            .admin()
            .create()
            .await?
            .can(UserPolicy::upload, ())
            .await?
    );
    assert!(
        User::factory()
            .manager()
            .create()
            .await?
            .can(UserPolicy::upload, ())
            .await?
    );
    assert!(!User::factory().create().await?.can(UserPolicy::upload, ()).await?);
    assert!(
        !User::factory()
            .guest()
            .create()
            .await?
            .can(UserPolicy::upload, ())
            .await?
    );

    Ok(())
}

#[laravel::test]
async fn a_guest_in_plus(app: Application) -> laravel::Result<()> {
    plus(&app);
    let guest = User::factory().guest().create().await?;
    let user = User::factory().create().await?;

    // Every user uploads to their own library in Plus, except guests, who have none.
    assert!(user.can(UserPolicy::upload, ()).await?);
    assert!(!guest.can(UserPolicy::upload, ()).await?);
    assert!(guest.is_guest().await?);
    assert!(!guest.can(UserPolicy::manage, ()).await?);
    assert_eq!(guest.assignable_roles(Edition::Plus).await?, []);
    for permission in Permission::ALL {
        assert!(!guest.has_permission_to(permission).await?, "{permission:?}");
    }

    // seePublicMediaEvenWhenExcludedInPreferences.
    let preferences = UserPreferences {
        include_public_media: false,
        ..guest.decoded_preferences()?
    };
    let mut guest = guest;
    update!(guest {
        preferences: preferences.to_column()?
    })
    .await?;
    assert!(guest.should_include_public_media().await?);

    Ok(())
}

#[laravel::test]
async fn activating_a_license(app: Application) -> laravel::Result<()> {
    let admin = User::factory().admin().create().await?;
    let manager = User::factory().manager().create().await?;

    assert!(admin.can(LicensePolicy::activate, ()).await?);
    assert!(!manager.can(LicensePolicy::activate, ()).await?);

    // Already Plus: nothing to activate, even for an admin.
    plus(&app);
    assert!(!admin.can(LicensePolicy::activate, ()).await?);

    Ok(())
}

#[laravel::test]
async fn passkeys_and_themes_belong_to_their_owner(_app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let admin = User::factory().admin().create().await?;
    let passkey = create!(Passkey::factory() { user: &owner }).await?;
    let theme = create!(Theme::factory() { user: &owner }).await?;

    assert!(owner.can(PasskeyPolicy::delete, &passkey).await?);
    assert!(!admin.can(PasskeyPolicy::delete, &passkey).await?);
    assert!(owner.can(ThemePolicy::own, &theme).await?);
    assert!(!admin.can(ThemePolicy::own, &theme).await?);

    Ok(())
}

#[laravel::test]
async fn a_role_rust_assigns_shows_in_phps_user_list(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_acl_rust_assigned") else {
        return Ok(());
    };
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/acl/users.php");
    // PHP's permission cache stays in this directory between the two PHP runs.
    let cache = tempfile::tempdir()?;
    let cache = cache.path().to_str().unwrap();
    let list = || -> laravel::Result<Value> { Ok(serde_json::from_str(&shared.php(&script, &[cache], ""))?) };

    let user_row = |list: &Value| list["users"][1].clone();
    let before = list()?;
    assert_eq!(
        user_row(&before),
        json!({ "email": "user@koel.test", "role": "user", "is_admin": false, "permissions": { "edit": true, "delete": true } })
    );
    assert_eq!(before["abilities"], json!([]));

    shared
        .app()
        .scope(async || {
            let user = User::first_where(User::email.eq("user@koel.test")).await?.unwrap();
            user.sync_role(Role::Manager).await
        })
        .await?;

    let after = list()?;
    assert_eq!(
        user_row(&after),
        json!({ "email": "user@koel.test", "role": "manager", "is_admin": false, "permissions": { "edit": true, "delete": true } })
    );
    assert_eq!(
        after["abilities"],
        json!([
            "manage podcasts",
            "manage radio stations",
            "manage songs",
            "manage users"
        ])
    );
    // The admin still can't edit or delete themselves in PHP's list either.
    assert_eq!(
        after["users"][0],
        json!({ "email": "admin@koel.test", "role": "admin", "is_admin": true, "permissions": { "edit": false, "delete": false } })
    );

    Ok(())
}
