//! Managing users and invitations over HTTP, and `koel:admin:set-user-role`: the non-delete,
//! non-avatar, non-prune parts of tests/Feature/UserTest.php, tests/Feature/KoelPlus/UserTest.php,
//! tests/Feature/UserInvitationTest.php, tests/Feature/KoelPlus/UserInvitationTest.php and
//! tests/Feature/Commands/SetUserRoleCommandTest.php. Where PHP is present, a user Rust created
//! or invited signs in on PHP and pings PHP's Subsonic API with the key Rust gave them.
//!
//! The apps point the front door at nothing, so a request Rust handed to PHP would get a 502.

use std::path::Path;
use std::sync::Arc;

use app::enums::Edition;
use app::helpers::{TestableIdentifier, Uuid};
use app::mail::users::UserInvite;
use app::models::{Organization, PersonalAccessToken, Role, User, now};
use app::services::license::LicenseStatus;
use app::services::user_invitation_service;
use app::services::user_service::{self, UserCreateData};
use app::services::token_manager;
use app::testing::SharedDatabase;
use laravel::mail;
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use laravel::time::SignedDuration;
use serde_json::{Value, json};

fn without_php() -> Application {
    app::testing::configure()
        .with_env("KOEL_LEGACY_URL", "http://127.0.0.1:9")
        .create()
}

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

async fn token(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

async fn admin() -> laravel::Result<User> {
    User::factory().admin().create().await
}

async fn by_email(email: &str) -> laravel::Result<Option<User>> {
    User::first_where(User::email.eq(email)).await
}

async fn password_is(user: &User, password: &str) -> laravel::Result<bool> {
    let user = User::find_or_fail(user.id).await?;
    Ok(match &user.password {
        Some(hash) => laravel::hash::check(password, hash).await,
        None => false,
    })
}

fn new_user(role: &str) -> Value {
    json!({ "name": "Foo", "email": "bar@baz.com", "password": "secret", "role": role })
}

/// `UserProspectResource::JSON_STRUCTURE`.
const PROSPECT_KEYS: [&str; 7] = ["type", "id", "name", "email", "avatar", "role", "is_prospect"];

fn assert_prospect(value: &Value) {
    for key in PROSPECT_KEYS {
        assert!(value.get(key).is_some(), "{key} missing from {value}");
    }
}

#[laravel::test(app = without_php)]
async fn creating_a_user_takes_managing_users(app: Application) -> laravel::Result<()> {
    // nonAdminCannotCreateUser
    let user = User::factory().create().await?;
    app.post("/api/users")
        .token(token(&user).await?)
        .json(new_user("user"))
        .await
        .assert_forbidden();
    assert!(by_email("bar@baz.com").await?.is_none());

    // adminCreatesUser: hashed password, the role, a public ID and a Subsonic API key.
    let admin = admin().await?;
    let response = app
        .post("/api/users")
        .token(token(&admin).await?)
        .json(new_user("admin"))
        .await;
    response.assert_created();
    let created = by_email("bar@baz.com").await?.expect("the user was created");
    assert!(password_is(&created, "secret").await?);
    assert_eq!(created.name, "Foo");
    assert_eq!(created.role().await?, Role::Admin);
    assert_eq!(created.organization_id, admin.organization_id);
    assert!(created.subsonic_api_key.as_deref().is_some_and(|key| !key.is_empty()));
    let json = response.json();
    assert_eq!(json["id"], json!(created.public_id));
    assert_eq!(json["role"], "admin");
    assert!(json.get("subsonic_api_key").is_none(), "only the user sees their key: {json}");

    // The alias route.
    app.post("/api/user")
        .token(token(&admin).await?)
        .json(json!({ "name": "Baz", "email": "baz@baz.com", "password": "secret", "role": "user" }))
        .await
        .assert_created();

    // A taken email, in any letter case the database matches.
    app.post("/api/users")
        .token(token(&admin).await?)
        .json(new_user("user"))
        .await
        .assert_unprocessable()
        .assert_json(json!({
            "message": "The email has already been taken.",
            "errors": { "email": ["The email has already been taken."] },
        }));

    Ok(())
}

#[laravel::test(app = without_php)]
async fn the_first_user_of_an_organization_owns_it(app: Application) -> laravel::Result<()> {
    let organization = Organization::factory().create().await?;
    let creator = User::factory().admin().for_(User::organization, &organization).create().await?;

    let created = user_service::create_user(
        UserCreateData {
            name: "Owner".into(),
            email: "owner@koel.test".into(),
            password: Some("secret".into()),
            role: Role::User,
        },
        Organization::find_or_fail(organization.id.clone()).await?,
    )
    .await?;
    assert_eq!(Organization::find_or_fail(organization.id.clone()).await?.owner_id, Some(created.id));

    // claimOwnership keeps an owner.
    user_service::create_user(
        UserCreateData {
            name: "Second".into(),
            email: "second@koel.test".into(),
            password: None,
            role: Role::User,
        },
        Organization::find_or_fail(organization.id.clone()).await?,
    )
    .await?;
    assert_eq!(Organization::find_or_fail(organization.id).await?.owner_id, Some(created.id));
    let _ = (creator, app);

    Ok(())
}

#[laravel::test(app = without_php)]
async fn roles_must_be_available_and_manageable(app: Application) -> laravel::Result<()> {
    let admin = admin().await?;
    let manager = User::factory().manager().create().await?;
    let other_manager = User::factory().manager().create().await?;

    // userWithNonAvailableRoleCannotBeCreated
    app.post("/api/users")
        .token(token(&admin).await?)
        .json(new_user("manager"))
        .await
        .assert_unprocessable()
        .assert_json(json!({
            "message": "Invalid role manager.",
            "errors": { "role": ["Invalid role manager."] },
        }));

    // privilegeEscalationIsForbiddenWhenCreating
    app.post("/api/users")
        .token(token(&manager).await?)
        .json(new_user("admin"))
        .await
        .assert_unprocessable()
        .assert_invalid(&["role"]);

    // privilegeEscalationIsForbiddenWhenUpdating, updatingUserToANonAvailableRoleIsNotAllowed:
    // a Community manager may give neither role, and validation comes before the policy.
    for role in ["admin", "manager"] {
        app.put(format!("/api/users/{}", other_manager.public_id.as_deref().unwrap()))
            .token(token(&manager).await?)
            .json(json!({ "role": role }))
            .await
            .assert_unprocessable()
            .assert_invalid(&["role", "name", "email"]);
    }
    let errors = app
        .put(format!("/api/users/{}", other_manager.public_id.as_deref().unwrap()))
        .token(token(&manager).await?)
        .json(json!({ "role": "admin" }))
        .await
        .json();
    assert_eq!(
        errors["errors"]["role"],
        json!(["The role admin is not manageable by the current user's role manager."])
    );

    // A value that is no role fails PHP's `Role::from()`: a 500, whatever else is wrong.
    app.post("/api/users")
        .token(token(&admin).await?)
        .json(json!({ "name": "", "email": "bad", "password": "short", "role": "nope" }))
        .await
        .assert_server_error();
    app.post("/api/invitations")
        .token(token(&admin).await?)
        .json(json!({ "emails": ["new@koel.test"], "role": 3 }))
        .await
        .assert_server_error();
    assert!(by_email("new@koel.test").await?.is_none());

    Ok(())
}

#[laravel::test(app = without_php)]
async fn plus_offers_managers(app: Application) -> laravel::Result<()> {
    plus(&app);
    let user = admin().await?;
    let admin = admin().await?;

    // creatingManagersIsOk
    app.post("/api/users")
        .token(token(&admin).await?)
        .json(json!({ "name": "Manager", "email": "foo@bar.com", "password": "secret", "role": "manager" }))
        .await
        .assert_created();
    assert_eq!(by_email("foo@bar.com").await?.unwrap().role().await?, Role::Manager);

    // updatingUsersToManagersIsOk
    app.put(format!("/api/users/{}", user.public_id.as_deref().unwrap()))
        .token(token(&admin).await?)
        .json(json!({ "name": "Manager", "email": "manager@bar.com", "role": "manager" }))
        .await
        .assert_ok()
        .assert_json_path("role", "manager");
    assert_eq!(User::find_or_fail(user.id).await?.role().await?, Role::Manager);

    Ok(())
}

#[laravel::test(app = without_php)]
async fn admin_updates_a_user(app: Application) -> laravel::Result<()> {
    let admin = admin().await?;
    let user = create!(User::factory() { avatar: "foo.jpg" }).await?;
    user.sync_role(Role::Admin).await?;
    token(&user).await?;

    // adminUpdatesUser: a new password revokes the user's tokens.
    let response = app
        .put(format!("/api/users/{}", user.public_id.as_deref().unwrap()))
        .token(token(&admin).await?)
        .json(json!({ "name": "Foo", "email": "bar@baz.com", "password": "new-secret", "role": "user" }))
        .await;
    response.assert_ok();
    assert_eq!(response.json()["role"], "user");
    let updated = User::find_or_fail(user.id).await?;
    assert!(password_is(&updated, "new-secret").await?);
    assert_eq!((updated.name.as_str(), updated.email.as_str()), ("Foo", "bar@baz.com"));
    assert_eq!(updated.role().await?, Role::User);
    assert!(PersonalAccessToken::of(&updated).get().await?.is_empty());

    // adminUpdatesUserKeepingAvatar, with PATCH, and without a password, which keeps it.
    app.patch(format!("/api/users/{}", user.public_id.as_deref().unwrap()))
        .token(token(&admin).await?)
        .json(json!({ "name": "Foo", "email": "bar@baz.com", "role": "user" }))
        .await
        .assert_ok();
    let updated = User::find_or_fail(user.id).await?;
    assert_eq!(updated.avatar.as_deref(), Some("foo.jpg"));
    assert!(password_is(&updated, "new-secret").await?);

    // Another user's email is taken; the user's own isn't, in the alias route too.
    let other = User::factory().create().await?;
    app.put(format!("/api/user/{}", user.public_id.as_deref().unwrap()))
        .token(token(&admin).await?)
        .json(json!({ "name": "Foo", "email": other.email, "role": "user" }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["email"]);

    Ok(())
}

#[laravel::test(app = without_php)]
async fn updating_takes_the_user_policy(app: Application) -> laravel::Result<()> {
    let admin = admin().await?;
    let manager = User::factory().manager().create().await?;
    let body = json!({ "name": "Foo", "email": "bar@baz.com", "password": "new-secret", "role": "user" });

    // creatingUsersWithHigherRoleIsNotAllowed
    app.put(format!("/api/users/{}", admin.public_id.as_deref().unwrap()))
        .token(token(&manager).await?)
        .json(body.clone())
        .await
        .assert_forbidden();

    // selfUpdateNotAllowed
    app.put(format!("/api/users/{}", admin.public_id.as_deref().unwrap()))
        .token(token(&admin).await?)
        .json(json!({ "name": "Foo", "email": "bar@baz.com", "role": "user" }))
        .await
        .assert_forbidden();
    assert_eq!(User::find_or_fail(admin.id).await?.role().await?, Role::Admin);

    // adminCannotUpdateUserOfAnotherOrganization
    let organization = Organization::factory().create().await?;
    let outsider = User::factory().for_(User::organization, &organization).create().await?;
    app.put(format!("/api/users/{}", outsider.public_id.as_deref().unwrap()))
        .token(token(&admin).await?)
        .json(json!({ "name": "Foo", "email": outsider.email, "role": "admin" }))
        .await
        .assert_forbidden();
    assert_eq!(User::find_or_fail(outsider.id).await?.name, outsider.name);

    // An invitee who hasn't accepted, and an unknown user.
    let prospect = User::factory().prospect().create().await?;
    app.put(format!("/api/users/{}", prospect.public_id.as_deref().unwrap()))
        .token(token(&admin).await?)
        .json(json!({ "name": "Foo", "email": prospect.email, "role": "user" }))
        .await
        .assert_forbidden()
        .assert_json(json!({ "message": "Cannot update a user prospect." }));
    app.put("/api/users/unknown")
        .token(token(&admin).await?)
        .json(body)
        .await
        .assert_not_found();

    Ok(())
}

#[laravel::test(app = without_php)]
async fn listing_users(app: Application) -> laravel::Result<()> {
    let admin = admin().await?;
    let regular = User::factory().create().await?;
    let organization = Organization::factory().create().await?;
    let outsider = User::factory().for_(User::organization, &organization).create().await?;

    // listingExcludesUsersOfAnotherOrganization, on both paths.
    for path in ["/api/users", "/api/user"] {
        let response = app.get(path).token(token(&admin).await?).await;
        response.assert_ok().assert_json_count(2);
        let rows = response.json();
        let row = |user: &User| {
            rows.as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == json!(user.public_id))
                .cloned()
        };
        assert!(row(&outsider).is_none());
        // listingIncludesEditAndDeletePermissionsForAdminViewingLowerRoleUser
        assert_eq!(row(&regular).unwrap()["permissions"], json!({ "edit": true, "delete": true }));
        // listingDeniesEditAndDeletePermissionsForSelf
        assert_eq!(row(&admin).unwrap()["permissions"], json!({ "edit": false, "delete": false }));
    }

    app.get("/api/users").token(token(&regular).await?).await.assert_forbidden();
    app.get("/api/users")
        .header("accept", "application/json")
        .await
        .assert_unauthorized();

    Ok(())
}

/// UserInvitationTest's `createProspect()`.
async fn create_prospect() -> laravel::Result<User> {
    let inviter = admin().await?;
    create!(User::factory() {
        invited_by_id: inviter.id,
        invitation_token: Uuid::generate(),
        invited_at: now(),
    })
    .await
}

#[laravel::test(app = without_php)]
async fn inviting_users(app: Application) -> laravel::Result<()> {
    let admin = admin().await?;
    let emails = json!({ "emails": ["foo@bar.io", "bar@baz.ai"], "role": "admin" });

    // nonAdminCannotInvite
    let mail = mail::fake();
    app.post("/api/invitations")
        .token(token(&User::factory().create().await?).await?)
        .json(json!({ "emails": ["foo@bar.io", "bar@baz.ai"], "role": "user" }))
        .await
        .assert_forbidden();
    mail.assert_nothing_sent();
    mail.assert_queued_times::<UserInvite>(0);

    // preventRoleEscalation, cannotInviteNonAvailableRole
    app.post("/api/invitations")
        .token(token(&User::factory().manager().create().await?).await?)
        .json(emails.clone())
        .await
        .assert_unprocessable()
        .assert_invalid(&["role"]);
    app.post("/api/invitations")
        .token(token(&admin).await?)
        .json(json!({ "emails": ["foo@bar.io"], "role": "manager" }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["role"]);

    // invite
    let response = app.post("/api/invitations").token(token(&admin).await?).json(emails.clone()).await;
    response.assert_ok();
    let invitees = response.json();
    assert_eq!(invitees.as_array().unwrap().len(), 2);
    for invitee in invitees.as_array().unwrap() {
        assert_prospect(invitee);
        assert_eq!(invitee["is_prospect"], true);
        assert_eq!(invitee["role"], "admin");
    }
    mail.assert_queued_times::<UserInvite>(2);
    mail.assert_queued_where::<UserInvite>(|queued| {
        queued.has_to("foo@bar.io") && queued.mailable().url.contains("invitation/accept/")
    });
    let invitee = by_email("foo@bar.io").await?.unwrap();
    assert_eq!(invitee.invited_by_id, Some(admin.id));
    assert!(invitee.is_prospect() && invitee.public_id.is_some() && invitee.subsonic_api_key.is_some());

    // Registered emails, item by item.
    app.post("/api/invitations")
        .token(token(&admin).await?)
        .json(json!({ "emails": ["new@bar.io", "foo@bar.io"], "role": "user" }))
        .await
        .assert_unprocessable()
        .assert_json(json!({
            "message": "The email foo@bar.io is already registered.",
            "errors": { "emails.1": ["The email foo@bar.io is already registered."] },
        }));

    Ok(())
}

#[laravel::test(app = without_php)]
async fn plus_invites_managers(app: Application) -> laravel::Result<()> {
    plus(&app);
    let mail = mail::fake();

    // canInviteRolesAvailableInCommunityEdition (KoelPlus)
    let response = app
        .post("/api/invitations")
        .token(token(&admin().await?).await?)
        .json(json!({ "emails": ["foo@bar.io", "bar@baz.ai"], "role": "manager" }))
        .await;
    response.assert_ok();
    assert_prospect(&response.json()[0]);
    mail.assert_queued_times::<UserInvite>(2);

    Ok(())
}

#[laravel::test(app = without_php)]
async fn looking_up_and_accepting_an_invitation(app: Application) -> laravel::Result<()> {
    // getProspect
    let prospect = create_prospect().await?;
    let token = prospect.invitation_token.clone().unwrap();
    let response = app.get(format!("/api/invitations?token={token}")).await;
    response.assert_ok();
    assert_prospect(&response.json());
    app.get("/api/invitations")
        .await
        .assert_unprocessable()
        .assert_invalid(&["token"]);

    // accept
    let response = app
        .post("/api/invitations/accept")
        .json(json!({ "token": token, "name": "Bruce Dickinson", "password": "SuperSecretPassword" }))
        .await;
    response.assert_ok();
    for key in ["token", "audio-token"] {
        assert!(response.json()[key].is_string(), "{key}");
    }
    let accepted = User::find_or_fail(prospect.id).await?;
    assert!(!accepted.is_prospect());
    assert_eq!(accepted.name, "Bruce Dickinson");
    assert!(accepted.invitation_accepted_at.is_some());
    assert!(password_is(&accepted, "SuperSecretPassword").await?);

    // The token works once. (A browser gets koel's 404 page with the message, as from PHP.)
    app.get(format!("/api/invitations?token={token}"))
        .header("accept", "application/json")
        .await
        .assert_not_found()
        .assert_json(json!({ "message": "The invitation token is invalid." }));

    Ok(())
}

#[laravel::test(app = without_php)]
async fn an_invitation_older_than_a_week_is_refused(app: Application) -> laravel::Result<()> {
    // refuseAnInvitationOlderThanAWeek
    let mut prospect = create_prospect().await?;
    update!(prospect { invited_at: Some(now() - SignedDuration::from_hours(24 * 8)) }).await?;
    let token = prospect.invitation_token.clone().unwrap();

    app.get(format!("/api/invitations?token={token}")).await.assert_not_found();
    app.post("/api/invitations/accept")
        .json(json!({ "token": token, "name": "Bruce Dickinson", "password": "SuperSecretPassword" }))
        .await
        .assert_not_found();
    assert!(User::find_or_fail(prospect.id).await?.is_prospect());

    Ok(())
}

#[laravel::test(app = without_php)]
async fn revoking_an_invitation(app: Application) -> laravel::Result<()> {
    // nonAdminCannotRevoke
    let prospect = create_prospect().await?;
    app.delete("/api/invitations")
        .token(token(&User::factory().create().await?).await?)
        .json(json!({ "email": prospect.email }))
        .await
        .assert_forbidden();
    assert!(User::find(prospect.id).await?.is_some());

    // cannotRevokeInvitationOfAnotherOrganization
    let admin = admin().await?;
    let organization = Organization::factory().create().await?;
    let outsider = User::factory()
        .prospect()
        .for_(User::organization, &organization)
        .create()
        .await?;
    app.delete("/api/invitations")
        .token(token(&admin).await?)
        .json(json!({ "email": outsider.email }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["email"]);
    assert!(User::find(outsider.id).await?.is_some());

    // A member's email is no invitation.
    app.delete("/api/invitations")
        .token(token(&admin).await?)
        .json(json!({ "email": admin.email }))
        .await
        .assert_not_found();

    // revoke
    app.delete("/api/invitations")
        .token(token(&admin).await?)
        .json(json!({ "email": prospect.email }))
        .await
        .assert_no_content();
    assert!(User::find(prospect.id).await?.is_none());

    Ok(())
}

#[laravel::test]
async fn set_user_role_command(app: Application) -> laravel::Result<()> {
    // setUserRole
    let user = create!(User::factory() { email: "jane@example.com" }).await?;
    app.command("koel:admin:set-user-role jane@example.com")
        .expects_choice("What role should the user have?", Role::Admin)
        .await
        .assert_successful()
        .assert_output_contains("The user's role has been set to 'admin'.");
    assert!(User::find_or_fail(user.id).await?.has_role(Role::Admin).await?);

    // failForNonExistentUser
    app.command("koel:admin:set-user-role nobody@example.com")
        .await
        .assert_failed()
        .assert_output_contains("The user account cannot be found.");

    Ok(())
}

/// The acceptance check: a user Rust created, and one Rust invited and then accepted, sign in on
/// PHP with their password and ping PHP's Subsonic API with the key Rust gave them.
#[laravel::test]
async fn users_rust_creates_sign_in_on_php(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_users_rust_created") else {
        return Ok(());
    };
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/users/login.php");

    let keys = shared
        .app()
        .scope(async || -> laravel::Result<[String; 2]> {
            let organization = Organization::default_organization().await?;
            let created = user_service::create_user(
                UserCreateData {
                    name: "Frank".into(),
                    email: "frank@koel.test".into(),
                    password: Some("Frank-Password-2026!".into()),
                    role: Role::User,
                },
                organization,
            )
            .await?;

            let inviter = User::first_where(User::organization_id.eq(created.organization_id.as_str()))
                .await?
                .expect("the fixture has users");
            let invitee = user_invitation_service::invite(&["ivy@koel.test".to_owned()], Role::User, &inviter)
                .await?
                .remove(0);
            let accepted = user_invitation_service::accept(
                invitee.invitation_token.as_deref().unwrap(),
                "Ivy",
                "Ivy-Password-2026!",
            )
            .await?;

            let key = |user: &User| user.subsonic_api_key.as_deref().unwrap().to_owned();
            Ok([key(&created), key(&accepted)])
        })
        .await?;

    for ((email, password), key) in [
        ("frank@koel.test", "Frank-Password-2026!"),
        ("ivy@koel.test", "Ivy-Password-2026!"),
    ]
    .into_iter()
    .zip(keys)
    {
        let result: Value = serde_json::from_str(&shared.php(&script, &[email, password, &key], ""))?;
        assert_eq!(
            result,
            json!({ "login": 200, "token": true, "ping_api_key": "ok", "ping_token": "ok" }),
            "{email}"
        );
    }

    Ok(())
}
