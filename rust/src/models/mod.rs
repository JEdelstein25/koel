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
use std::pin::Pin;

use laravel::db::{AnyRow, Decode, Nullable, Value};
use laravel::model::{Column, Draft, FillValue, KeySource, Model, ModelKey};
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
mod has_mbid;
mod hidden_song;
mod interaction;
mod json_text;
mod library_writes;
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
pub mod search;
mod setting;
mod smart_playlist;
mod song;
mod song_analysis;
mod theme;
mod transcode;
mod user;
pub mod user_preferences;
pub mod writes;

pub use acl::{
    AclPermission, AclRole, GUARD as ACL_GUARD, ModelHasPermission, ModelHasRole, Permission, PermissionHolder, Role,
    RoleHolder,
};
pub use agent_conversation::*;
pub use album::{Album, AlbumFactory};
pub use artist::{Artist, ArtistFactory};
pub use audit::Audit;
pub use duplicate_upload::{DuplicateUpload, DuplicateUploadFactory};
pub use embed::*;
pub use encyclopedia_cache::*;
pub use favorite::*;
pub use folder::{Folder, FolderFactory};
pub use genre::{Genre, GenreFactory};
pub use hidden_song::*;
pub use interaction::*;
pub use json_text::JsonText;
pub use license::{License, LicenseFactory, LicenseInstance, LicenseMeta, parse_datetime as parse_license_time};
pub use organization::{Organization, OrganizationFactory};
pub use passkey::{Passkey, PasskeyFactory};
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
pub use setting::{Setting, SettingFactory};
pub use smart_playlist::*;
pub use song::{Song, SongFactory};
pub use song_analysis::{SongAnalysis, SongAnalysisFactory};
pub use theme::{Theme, ThemeFactory, ThemeProperties};
pub use transcode::{Transcode, TranscodeFactory};
pub use user::{User, UserFactory};
pub use user_preferences::UserPreferences;

/// The current time the way PHP stores it: UTC, in whole seconds.
pub fn now() -> DateTime {
    let now = laravel::now().datetime();

    now.with()
        .subsec_nanosecond(0)
        .build()
        .expect("whole seconds are a valid time")
}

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

/// A column value that resolves when the row is created, such as the key of a song a factory
/// creates first for a column that isn't a `#[belongs_to]` relation.
pub struct Later<T>(Pin<Box<dyn Future<Output = laravel::Result<T>> + Send>>);

impl<T> Later<T> {
    pub fn new(value: impl Future<Output = laravel::Result<T>> + Send + 'static) -> Self {
        Self(Box::pin(value))
    }
}

impl<T: Send + 'static> FillValue<T> for Later<T> {
    fn fill(self) -> impl Future<Output = laravel::Result<T>> + Send + 'static {
        self.0
    }
}

/// Fake values the factories use that `Faker` doesn't make.
pub mod fake {
    use laravel::model::Faker;

    /// An MD5-like hash: 32 lowercase hex digits.
    pub fn md5(fake: &mut Faker) -> String {
        (0..32)
            .map(|_| char::from_digit(fake.number(0..16u32), 16).expect("a hex digit"))
            .collect()
    }

    pub fn year(fake: &mut Faker) -> i32 {
        fake.number(1970..=2026)
    }

    /// A CSS hex color, such as `#1a2b3c`.
    pub fn hex_color(fake: &mut Faker) -> String {
        format!("#{:06x}", fake.number(0..=0xff_ffffu32))
    }

    pub fn color_name(fake: &mut Faker) -> String {
        const COLORS: [&str; 12] = [
            "Aqua", "Black", "Blue", "Fuchsia", "Gray", "Green", "Lime", "Maroon", "Navy", "Olive", "Purple", "Teal",
        ];
        (*fake.pick(&COLORS)).to_owned()
    }

    /// A float in `range` with `decimals` digits after the point, as Faker's `randomFloat`.
    pub fn float(fake: &mut Faker, range: std::ops::RangeInclusive<f64>, decimals: i32) -> f64 {
        let factor = 10f64.powi(decimals);
        (fake.float(range) * factor).round() / factor
    }

    pub fn image_url(fake: &mut Faker) -> String {
        format!("{}/{}.png", fake.url().trim_end_matches('/'), fake.alphanumeric(8))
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

        /// A search index holds the key as text.
        impl laravel::search::__FieldType for $name {
            const KIND: laravel::search::Kind = laravel::search::Kind::Id;

            fn __json(&self) -> serde_json::Value {
                serde_json::Value::String(self.0.clone())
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
