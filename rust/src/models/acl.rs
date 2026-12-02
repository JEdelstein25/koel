//! koel's roles and permissions (app/Enums/Acl) and the spatie/laravel-permission tables that hold
//! them: `roles`, `permissions`, `role_has_permissions`, `model_has_roles` and
//! `model_has_permissions`. Every row uses the `api` guard, and `model_type` holds PHP's class
//! name for users, `App\Models\User`.

use std::fmt;
use std::str::FromStr;

use laravel::model::{BelongsToMany, Changes, Draft, Hooks, MorphKey, join_row, model, morph};
use laravel::time::civil::DateTime;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::enums::Edition;
use crate::models::{User, now};

/// The guard every role and permission row belongs to.
pub const GUARD: &str = "api";

/// A user's role. koel gives each user one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Admin,
    Manager,
    User,
    Guest,
}

impl Role {
    pub const ALL: [Role; 4] = [Role::Admin, Role::Manager, Role::User, Role::Guest];

    /// The role's `roles.name`.
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::Manager => "manager",
            Role::User => "user",
            Role::Guest => "guest",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Role::Admin => "Admin",
            Role::Manager => "Manager",
            Role::User => "User",
            Role::Guest => "Guest",
        }
    }

    /// The role of a user who has none, or whose role koel doesn't know.
    pub fn default_role() -> Self {
        Role::User
    }

    pub fn level(self) -> u8 {
        match self {
            Role::Admin => 3,
            Role::Manager => 2,
            Role::User => 1,
            Role::Guest => 0,
        }
    }

    pub fn greater_than(self, other: Self) -> bool {
        self.level() > other.level()
    }

    pub fn less_than(self, other: Self) -> bool {
        self.level() < other.level()
    }

    pub fn can_manage(self, other: Self) -> bool {
        self.level() >= other.level()
    }

    /// Whether `edition` offers the role: managers and guests are Plus-only.
    pub fn available(self, edition: Edition) -> bool {
        match self {
            Role::Admin | Role::User => true,
            Role::Manager | Role::Guest => edition.is_plus(),
        }
    }

    /// Fails with PHP's `KoelPlusRequiredException` message when `edition` doesn't offer the role.
    pub fn assert_available(self, edition: Edition) -> laravel::Result<()> {
        if self.available(edition) {
            Ok(())
        } else {
            Err(laravel::Error::msg("This feature is only available in Koel Plus."))
        }
    }

    /// The roles `edition` offers, in declaration order (PHP's `allAvailable()`).
    pub fn all_available(edition: Edition) -> Vec<Role> {
        Role::ALL.into_iter().filter(|role| role.available(edition)).collect()
    }

    pub fn description(self, edition: Edition) -> &'static str {
        let community = edition.is_community();

        match self {
            Role::Admin => "Admins can manage everything.",
            Role::Manager if community => {
                "Managers can manage users, upload musics, and perform other management tasks."
            }
            Role::Manager => "Managers can manage users and perform other management tasks.",
            Role::User if community => "Users can play music and manage their own playlists.",
            Role::User => "Users can upload and manage their own music.",
            Role::Guest => {
                "Guests can only play music shared by others; they cannot upload or manage their own library."
            }
        }
    }

    /// PHP's `toArray()`.
    pub fn to_array(self, edition: Edition) -> Value {
        json!({
            "id": self.as_str(),
            "label": self.label(),
            "level": self.level(),
            "is_default": self == Role::default_role(),
            "description": self.description(edition),
        })
    }
}

impl fmt::Display for Role {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for Role {
    type Err = laravel::Error;

    fn from_str(name: &str) -> laravel::Result<Self> {
        Role::ALL
            .into_iter()
            .find(|role| role.as_str() == name)
            .ok_or_else(|| laravel::Error::msg(format!("`{name}` is not a koel role")))
    }
}

/// What a role allows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Permission {
    #[serde(rename = "manage settings")]
    ManageSettings,
    #[serde(rename = "manage users")]
    ManageUsers,
    #[serde(rename = "manage songs")]
    ManageSongs,
    #[serde(rename = "manage radio stations")]
    ManageRadioStations,
    #[serde(rename = "manage podcasts")]
    ManagePodcasts,
}

impl Permission {
    pub const ALL: [Permission; 5] = [
        Permission::ManageSettings,
        Permission::ManageUsers,
        Permission::ManageSongs,
        Permission::ManageRadioStations,
        Permission::ManagePodcasts,
    ];

    /// The permission's `permissions.name`.
    pub fn as_str(self) -> &'static str {
        match self {
            Permission::ManageSettings => "manage settings",
            Permission::ManageUsers => "manage users",
            Permission::ManageSongs => "manage songs",
            Permission::ManageRadioStations => "manage radio stations",
            Permission::ManagePodcasts => "manage podcasts",
        }
    }
}

impl FromStr for Permission {
    type Err = laravel::Error;

    fn from_str(name: &str) -> laravel::Result<Self> {
        Permission::ALL
            .into_iter()
            .find(|permission| permission.as_str() == name)
            .ok_or_else(|| laravel::Error::msg(format!("`{name}` is not a koel permission")))
    }
}

/// The models that hold roles and permissions in `model_has_roles` and `model_has_permissions`.
#[morph]
pub enum RoleHolder {
    User(User),
}

/// The models that hold permissions directly. They are the models that hold roles.
pub type PermissionHolder = RoleHolder;

/// A row of `model_has_roles`.
#[join_row(table = "model_has_roles")]
pub struct ModelHasRole {
    pub model: MorphKey<RoleHolder>,
}

/// A row of `model_has_permissions`.
#[join_row(table = "model_has_permissions")]
pub struct ModelHasPermission {
    pub model: MorphKey<PermissionHolder>,
}

/// A row of `roles`.
#[model(table = "roles", hooks)]
pub struct AclRole {
    pub id: i64,
    pub name: String,
    pub guard_name: String,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[belongs_to_many(
        table = "role_has_permissions",
        foreign_join_key = "role_id",
        related_join_key = "permission_id"
    )]
    pub permissions: BelongsToMany<AclPermission>,
}

impl AclRole {
    /// The role's row, which the seeders create.
    pub async fn of(role: Role) -> laravel::Result<AclRole> {
        AclRole::query()
            .filter(AclRole::name.eq(role.as_str()) & AclRole::guard_name.eq(GUARD))
            .first_or_fail()
            .await
    }
}

impl Hooks for AclRole {
    async fn creating(role: &mut Draft<Self>) -> laravel::Result<()> {
        let now = now();
        role.set(AclRole::created, Some(now));
        role.set(AclRole::updated, Some(now));
        Ok(())
    }

    async fn updating(&mut self, _: &Changes<Self>) -> laravel::Result<()> {
        self.updated = Some(now());
        Ok(())
    }
}

/// A row of `permissions`.
#[model(table = "permissions", hooks)]
pub struct AclPermission {
    pub id: i64,
    pub name: String,
    pub guard_name: String,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,
}

impl AclPermission {
    /// The permission's row, which the seeders create.
    pub async fn of(permission: Permission) -> laravel::Result<AclPermission> {
        AclPermission::query()
            .filter(AclPermission::name.eq(permission.as_str()) & AclPermission::guard_name.eq(GUARD))
            .first_or_fail()
            .await
    }
}

impl Hooks for AclPermission {
    async fn creating(permission: &mut Draft<Self>) -> laravel::Result<()> {
        let now = now();
        permission.set(AclPermission::created, Some(now));
        permission.set(AclPermission::updated, Some(now));
        Ok(())
    }

    async fn updating(&mut self, _: &Changes<Self>) -> laravel::Result<()> {
        self.updated = Some(now());
        Ok(())
    }
}
