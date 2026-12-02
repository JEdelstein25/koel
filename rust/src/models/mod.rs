//! Models for the tables koel's PHP migrations create, one file per model.
//!
//! Time columns are `civil::DateTime` in UTC, not `Timestamp`: PHP writes them as
//! `Y-m-d H:i:s` wall-clock UTC text, and `Timestamp` writes `…T…+00:00` on SQLite and shifts by
//! the session time zone on PostgreSQL. Because the framework only fills `Timestamp` fields named
//! `created_at` and `updated_at`, models name those fields `created` and `updated` and set them in
//! their hooks with [`now`].
//!
//! A PHP accessor that changes how a column reads, such as `Song::$title` falling back to the file
//! name, is a method named after the column, and the raw column is a `raw_` field.
//!
//! A JSON column that a PHP cast reads into a value is a [`JsonText`] of that value.

use std::borrow::Cow;
use std::fmt;

use laravel::db::{AnyRow, Decode, Nullable, Value};
use laravel::model::{Column, Draft, KeySource, Model, ModelKey};
use laravel::time::civil::DateTime;
use serde::{Deserialize, Serialize};

mod acl;
mod agent_conversation;
mod album;
mod artist;
mod audit;
mod duplicate_upload;
mod embed;
mod encyclopedia_cache;
mod favorite;
mod folder;
mod genre;
mod hidden_song;
mod interaction;
mod json_text;
mod license;
mod organization;
mod passkey;
mod password_reset;
mod personal_access_token;
mod play;
mod playlist;
mod playlist_collaboration_token;
mod playlist_folder;
mod playlist_song;
mod playlist_user;
mod podcast;
mod podcast_user;
mod queue_state;
mod radio_station;
mod rating;
mod scanned_file;
mod setting;
mod smart_playlist;
mod song;
mod song_analysis;
mod theme;
mod transcode;
mod user;
pub mod user_preferences;

pub use acl::{
    AclPermission, AclRole, ModelHasPermission, ModelHasRole, Permission, PermissionHolder, Role, RoleHolder,
};
pub use agent_conversation::*;
pub use album::Album;
pub use artist::Artist;
pub use audit::Audit;
pub use duplicate_upload::DuplicateUpload;
pub use embed::*;
pub use encyclopedia_cache::*;
pub use favorite::*;
pub use folder::Folder;
pub use genre::Genre;
pub use hidden_song::*;
pub use interaction::*;
pub use json_text::JsonText;
pub use license::{License, LicenseInstance, LicenseMeta};
pub use organization::Organization;
pub use passkey::Passkey;
pub use password_reset::PasswordReset;
pub use personal_access_token::PersonalAccessToken;
pub use play::*;
pub use playlist::*;
pub use playlist_collaboration_token::*;
pub use playlist_folder::*;
pub use playlist_song::*;
pub use playlist_user::*;
pub use podcast::*;
pub use podcast_user::*;
pub use queue_state::*;
pub use radio_station::*;
pub use rating::*;
pub use scanned_file::ScannedFile;
pub use setting::Setting;
pub use smart_playlist::*;
pub use song::Song;
pub use song_analysis::SongAnalysis;
pub use theme::{Theme, ThemeProperties};
pub use transcode::Transcode;
pub use user::User;
pub use user_preferences::UserPreferences;

/// The current time the way PHP stores it: UTC, in whole seconds.
pub fn now() -> DateTime {
    let now = laravel::now().datetime();

    now.with()
        .subsec_nanosecond(0)
        .build()
        .expect("whole seconds are a valid time")
}

/// Runs before every model write, from each model's hooks.
///
/// The audit trail and the search-index callback (#57) go here.
pub(crate) fn writing<M: Model>() {}

/// Fills `created_at` and `updated_at` on a create that doesn't set them, as Eloquent does.
pub(crate) fn stamp_new<M: Model>(
    draft: &mut Draft<M>,
    created: Column<M, Option<DateTime>>,
    updated: Column<M, Option<DateTime>>,
) {
    let now = now();
    if draft.get(created).is_none_or(Option::is_none) {
        draft.set(created, Some(now));
    }
    if draft.get(updated).is_none_or(Option::is_none) {
        draft.set(updated, Some(now));
    }
}

/// A key PHP generates and stores as text.
macro_rules! text_key {
    ($(#[$doc:meta])* $name:ident, $generate:expr) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(&self.0)
            }
        }

        impl laravel::url::RouteParam for $name {
            fn to_route_param(&self) -> String {
                self.0.clone()
            }
        }

        impl ModelKey for $name {
            fn source() -> KeySource<Self> {
                KeySource::Generated(Self($generate))
            }
        }

        impl Decode for $name {
            fn decode(row: &AnyRow, index: usize) -> laravel::Result<Self> {
                String::decode(row, index).map(Self)
            }
        }

        impl Nullable for $name {
            fn null() -> Value<'static> {
                Value::Text(None)
            }
        }

        impl From<$name> for Value<'_> {
            fn from(key: $name) -> Self {
                Value::Text(Some(Cow::Owned(key.0)))
            }
        }

        impl<'a> From<&'a $name> for Value<'a> {
            fn from(key: &'a $name) -> Self {
                Value::Text(Some(Cow::Borrowed(&key.0)))
            }
        }

        impl<'a> From<&&'a $name> for Value<'a> {
            fn from(key: &&'a $name) -> Self {
                (*key).into()
            }
        }
    };
}

text_key!(
    /// A lowercase ULID key, as PHP's `HasUlids` generates: albums and artists. Laravel Rust's
    /// `Ulid` writes uppercase, which PHP's lookups by key wouldn't find on PostgreSQL.
    UlidKey,
    laravel::str::ulid().to_string().to_lowercase()
);

text_key!(
    /// A version 7 UUID key in a text column, as PHP's `HasUuids` generates: songs, folders and
    /// transcodes. Laravel Rust's `Uuid` binds as PostgreSQL's `uuid` type, which doesn't compare
    /// with koel's `varchar` columns.
    UuidKey,
    laravel::str::uuid7().to_string()
);
