use laravel::crypt::Encrypted;
use laravel::db::{Builder, col};
use laravel::hash::PasswordHash;
use laravel::model::{
    BelongsTo, Changes, Draft, Faker, HasMany, Hooks, IntoCreate, MorphToMany, create, factory, model,
};
use laravel::time::civil::DateTime;

use crate::enums::Edition;
use crate::helpers::{TestableIdentifier, Uuid};
use crate::models::{
    AclPermission, AclRole, Later, ModelHasPermission, ModelHasRole, Organization, Passkey, Permission, PodcastUser,
    Role, Theme, UserPreferences, UuidKey, now,
};
use crate::policies::UserPolicy;

/// A row of `users` (app/Models/User.php).
///
/// `password` is the bcrypt hash PHP checks. `subsonic_api_key`, `two_factor_secret` and
/// `two_factor_recovery_codes` are decrypted on load and encrypted on write, like PHP's `encrypted`
/// and `encrypted:array` casts (`Crypt::encryptString`); a value no key decrypts fails the query.
/// The columns PHP hides from JSON are skipped when a user serializes.
#[model(morph = "App\\Models\\User", hooks)]
pub struct User {
    pub id: i64,
    pub organization_id: String,
    pub public_id: Option<String>,
    pub name: String,
    pub email: String,
    #[serde(skip)]
    pub password: Option<PasswordHash>,
    /// The JSON PHP keeps preferences in; read and write it with [`User::decoded_preferences`] and
    /// [`UserPreferences::to_column`].
    #[serde(skip)]
    pub preferences: Option<String>,
    #[serde(skip)]
    pub remember_token: Option<String>,
    #[column("created_at")]
    #[serde(skip)]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(skip)]
    pub updated: Option<DateTime>,
    pub invitation_token: Option<String>,
    pub invited_at: Option<DateTime>,
    #[serde(skip)]
    pub invitation_accepted_at: Option<DateTime>,
    pub invited_by_id: Option<i64>,
    pub avatar: Option<String>,
    pub sso_provider: Option<String>,
    pub sso_id: Option<String>,
    #[serde(skip)]
    pub subsonic_api_key: Option<Encrypted<String>>,
    #[serde(skip)]
    pub subsonic_api_key_hash: Option<String>,
    #[serde(skip)]
    pub two_factor_secret: Option<Encrypted<String>>,
    #[serde(skip)]
    pub two_factor_recovery_codes: Option<Encrypted<Vec<String>>>,
    #[serde(skip)]
    pub two_factor_confirmed_at: Option<DateTime>,
    pub deletion_requested_at: Option<DateTime>,

    #[belongs_to]
    pub organization: BelongsTo<Organization>,
    #[belongs_to(foreign_key = "invited_by_id")]
    pub invited_by: BelongsTo<Option<User>>,
    #[has_many]
    pub themes: HasMany<Theme>,
    #[has_many]
    pub passkeys: HasMany<Passkey>,
    #[morph_to_many(ModelHasRole::model, related_join_key = "role_id")]
    pub roles: MorphToMany<AclRole>,
    #[morph_to_many(ModelHasPermission::model, related_join_key = "permission_id")]
    pub permissions: MorphToMany<AclPermission>,
}

impl User {
    pub const FIRST_ADMIN_NAME: &str = "Koel";
    pub const FIRST_ADMIN_EMAIL: &str = "admin@koel.dev";
    pub const FIRST_ADMIN_PASSWORD: &str = "KoelIsCool";
    pub const DEMO_PASSWORD: &str = "demo";
    pub const DEMO_USER_DOMAIN: &str = "demo.koel.dev";
    pub const INVITATION_LIFETIME_DAYS: i64 = 7;

    /// Loads the roles and permissions with each user, as PHP's `$with` does.
    pub fn with_acl(query: Builder<User>) -> Builder<User> {
        query.with((User::roles, User::permissions))
    }

    /// The user's preferences, decoded as `UserPreferencesCast` does.
    pub fn decoded_preferences(&self) -> laravel::Result<UserPreferences> {
        UserPreferences::from_column(self.preferences.as_deref())
    }

    /// The names of the user's roles, from the loaded roles or the database.
    pub async fn role_names(&self) -> laravel::Result<Vec<String>> {
        let roles = match self.roles.try_loaded() {
            Some(roles) => roles.to_vec(),
            None => self.roles().get().await?,
        };

        Ok(roles.into_iter().map(|role| role.name).collect())
    }

    /// The user's one role: the default role when they have none or one koel doesn't know. Like
    /// PHP's `role` attribute, it fails when the user has more than one.
    pub async fn role(&self) -> laravel::Result<Role> {
        let names = self.role_names().await?;

        match names.as_slice() {
            [] => Ok(Role::default_role()),
            [name] => Ok(name.parse().unwrap_or_else(|_| Role::default_role())),
            _ => Err(laravel::Error::msg(format!("user {} has more than one role", self.id))),
        }
    }

    /// spatie's `hasRole`.
    pub async fn has_role(&self, role: Role) -> laravel::Result<bool> {
        Ok(self.role_names().await?.iter().any(|name| name == role.as_str()))
    }

    /// Makes `role` the user's only role (spatie's `syncRoles`).
    ///
    /// Like spatie's, it leaves PHP's `spatie.permission.cache` alone: that entry holds the
    /// permissions and which role grants each, not who has which role, which PHP reads from
    /// `model_has_roles` on every request.
    pub async fn sync_role(&self, role: Role) -> laravel::Result<()> {
        let role = AclRole::of(role).await?;
        self.roles().sync([role.id]).await?;

        Ok(())
    }

    /// spatie's `hasPermissionTo`: whether the user's role, or the user directly, has `permission`.
    pub async fn has_permission_to(&self, permission: Permission) -> laravel::Result<bool> {
        let direct = self
            .permissions()
            .query()
            .filter(AclPermission::name.eq(permission.as_str()))
            .exists()
            .await?;
        if direct {
            return Ok(true);
        }

        for role in self.roles().get().await? {
            let granted = role
                .permissions()
                .query()
                .filter(AclPermission::name.eq(permission.as_str()))
                .exists()
                .await?;
            if granted {
                return Ok(true);
            }
        }

        Ok(false)
    }

    /// The decision on an ability after its policy answered `result`: AppServiceProvider's
    /// `Gate::after(fn (User $user) => $user->hasRole(Role::ADMIN))`. An `after` callback only
    /// decides an ability that nothing else did, so an admin passes every ability no policy
    /// answered, and a policy's `false` still denies an admin.
    pub async fn gate_after(&self, result: Option<bool>) -> laravel::Result<bool> {
        match result {
            Some(result) => Ok(result),
            None => self.has_role(Role::Admin).await,
        }
    }

    /// The roles the user may give others in `edition`, lowest level first (PHP's
    /// `getAssignableRoles()`): none unless they may manage users.
    pub async fn assignable_roles(&self, edition: Edition) -> laravel::Result<Vec<Role>> {
        if !UserPolicy::manage(self).await? {
            return Ok(Vec::new());
        }

        let own = self.role().await?;
        let mut roles: Vec<Role> = Role::all_available(edition)
            .into_iter()
            .filter(|role| own.can_manage(*role))
            .collect();
        roles.sort_by_key(|role| role.level());

        Ok(roles)
    }

    /// `subscribedToPodcast()`: whether the user has a `podcast_user` row for the podcast.
    pub async fn subscribed_to_podcast(&self, podcast_id: &UuidKey) -> laravel::Result<bool> {
        PodcastUser::query()
            .filter(col("user_id").eq(self.id))
            .filter(col("podcast_id").eq(podcast_id.to_string()))
            .exists()
            .await
    }

    pub async fn is_guest(&self) -> laravel::Result<bool> {
        Ok(self.role().await? == Role::Guest)
    }

    pub fn has_two_factor_enabled(&self) -> bool {
        self.two_factor_confirmed_at.is_some()
    }

    pub fn is_pending_deletion(&self) -> bool {
        self.deletion_requested_at.is_some()
    }

    pub fn is_prospect(&self) -> bool {
        self.invitation_token
            .as_deref()
            .is_some_and(|token| !token.is_empty() && token != "0")
    }

    pub fn has_custom_avatar(&self) -> bool {
        self.avatar
            .as_deref()
            .is_some_and(|avatar| !avatar.is_empty() && avatar != "0")
    }

    pub fn can_set_password_without_current_one(&self) -> bool {
        self.password.as_ref().is_none_or(|hash| hash.as_ref().is_empty())
    }

    pub fn avatar_url(&self) -> String {
        crate::helpers::avatar_or_gravatar(self.avatar.as_deref(), &self.email)
    }

    pub fn connected_to_lastfm(&self) -> laravel::Result<bool> {
        Ok(self
            .decoded_preferences()?
            .lastfm_session_key
            .is_some_and(|key| !key.is_empty()))
    }

    pub async fn should_include_public_media(&self) -> laravel::Result<bool> {
        Ok(self.is_guest().await? || self.decoded_preferences()?.include_public_media)
    }
}

/// koel's users authenticate with tokens (`app::http::auth`), never through a session guard.
impl laravel::auth::Authenticatable for User {
    type Id = i64;

    fn auth_id(&self) -> i64 {
        self.id
    }

    fn auth_password(&self) -> Option<&PasswordHash> {
        self.password.as_ref()
    }

    fn remember_token(&self) -> Option<&str> {
        self.remember_token.as_deref()
    }
}

/// database/factories/UserFactory.php. The password is `secret`, and the user belongs to the
/// default organization.
#[factory(User)]
pub struct UserFactory;

impl UserFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<User> {
        let preferences = UserPreferences {
            lastfm_session_key: Some(fake.alphanumeric(16)),
            ..UserPreferences::default()
        };

        create!(User {
            name: fake.name(),
            email: fake.unique().email(),
            password: "secret",
            preferences: preferences.to_column().expect("the preferences encrypt"),
            remember_token: fake.alphanumeric(10),
            organization_id: Later::new(async { Ok(Organization::default_organization().await?.id) }),
            ..
        })
    }

    pub fn admin(self) -> Self {
        self.with_role(Role::Admin)
    }

    pub fn manager(self) -> Self {
        self.with_role(Role::Manager)
    }

    pub fn guest(self) -> Self {
        self.with_role(Role::Guest)
    }

    /// Invited by a new admin and yet to accept.
    pub fn prospect(self) -> Self {
        self.state(|user, fake| {
            user.invitation_token(fake.alphanumeric(16))
                .invited_at(now())
                .invited_by(User::factory().admin())
        })
    }

    fn with_role(self, role: Role) -> Self {
        self.after_creating(move |user| async move { user.sync_role(role).await })
    }
}

impl Hooks for User {
    /// Gives a new user a public ID and, without one, a Subsonic API key (UserObserver), and its
    /// timestamps.
    async fn creating(user: &mut Draft<Self>) -> laravel::Result<()> {
        if user.get(User::public_id).is_none_or(Option::is_none) {
            user.set(User::public_id, Some(Uuid::generate()));
        }
        crate::services::subsonic_auth::assign_api_key_when_missing(user).await?;
        let now = now();
        user.set(User::created, Some(now));
        user.set(User::updated, Some(now));
        Ok(())
    }

    async fn updating(&mut self, _: &Changes<Self>) -> laravel::Result<()> {
        self.updated = Some(now());
        Ok(())
    }
}
