//! The license koel runs under: PHP's `LicenseService` (status only) and the `License` facade's
//! `isPlus()`, `isCommunity()` and `requirePlus()`.
//!
//! [`LicenseService`] is registered in `src/app.rs` as the application's [`LicenseStatus`], so
//! [`edition()`] and everything that reads it (policies, roles, the Plus gate) follow the real
//! license. A test makes koel Plus or Community without a license with
//! `app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>)`.
//!
//! Like PHP's, the service resolves the status once per request (the context keeps it) and caches
//! it, so only the first request after the cache expires asks the license API. The cache key is
//! Rust's own: PHP's `license_status` holds a serialized PHP object.

use async_trait::async_trait;
use laravel::cache;
use laravel::db::{self, col};
use laravel::http::client::Error as HttpError;
use laravel::model::{create, update};
use laravel::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha1::{Digest, Sha1};

use crate::crypt::SerializedString;
use crate::enums::Edition;
use crate::http::integrations::Connector;
use crate::models::{License, LicenseInstance, LicenseMeta, parse_license_time};

/// Tells which edition koel runs as.
#[async_trait]
pub trait LicenseStatus: Send + Sync {
    async fn edition(&self) -> laravel::Result<Edition>;
}

/// A fixed edition, for tests.
#[async_trait]
impl LicenseStatus for Edition {
    async fn edition(&self) -> laravel::Result<Edition> {
        Ok(*self)
    }
}

/// The edition the registered [`LicenseStatus`] reports, or Community when none is registered.
pub async fn edition() -> laravel::Result<Edition> {
    match laravel::resolve::<dyn LicenseStatus>().await {
        Ok(status) => status.edition().await,
        Err(_) => Ok(Edition::Community),
    }
}

/// `License::isPlus()`.
pub async fn is_plus() -> laravel::Result<bool> {
    Ok(edition().await?.is_plus())
}

/// `License::isCommunity()`.
pub async fn is_community() -> laravel::Result<bool> {
    Ok(edition().await?.is_community())
}

/// `License::requirePlus()`: fails with `KoelPlusRequiredException`'s message on Community.
pub async fn require_plus() -> laravel::Result<()> {
    if is_plus().await? {
        Ok(())
    } else {
        Err(laravel::Error::msg("This feature is only available in Koel Plus."))
    }
}

/// App\Enums\LicenseStatus.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Valid,
    Invalid,
    NoLicense,
    Unknown,
}

/// App\Values\License\LicenseStatus: the status and the license it is about (none for
/// [`Status::NoLicense`]), by ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedStatus {
    pub status: Status,
    pub license_id: Option<i64>,
}

impl ResolvedStatus {
    fn new(status: Status, license_id: i64) -> Self {
        Self {
            status,
            license_id: Some(license_id),
        }
    }

    pub fn is_valid(&self) -> bool {
        self.status == Status::Valid
    }

    pub fn has_no_license(&self) -> bool {
        self.status == Status::NoLicense
    }

    /// The license the status is about, if it still exists.
    pub async fn license(&self) -> laravel::Result<Option<License>> {
        match self.license_id {
            Some(id) => License::find(id).await,
            None => Ok(None),
        }
    }
}

/// The context key of the request's resolved status (PHP's `$resolvedStatus` in the scoped
/// service).
const RESOLVED_KEY: &str = "koel.license_status";
/// The cache key. PHP's `license_status` holds a serialized PHP object neither backend can share.
pub const CACHE_KEY: &str = "koel_rust_license_status";

/// PHP's `LicenseService`, as far as the license status goes.
pub struct LicenseService;

#[async_trait]
impl LicenseStatus for LicenseService {
    async fn edition(&self) -> laravel::Result<Edition> {
        Ok(if Self::status(true).await?.is_valid() {
            Edition::Plus
        } else {
            Edition::Community
        })
    }
}

impl LicenseService {
    /// `getStatus($checkCache)`: the status this request already resolved, else the cached one,
    /// else the license API's answer. Without `check_cache`, it asks the API again.
    pub async fn status(check_cache: bool) -> laravel::Result<ResolvedStatus> {
        if check_cache && let Some(status) = laravel::context::get_hidden::<ResolvedStatus>(RESOLVED_KEY) {
            return Ok(status);
        }

        let status = Self::resolve(check_cache).await?;
        laravel::context::add_hidden(RESOLVED_KEY, status);

        Ok(status)
    }

    async fn resolve(check_cache: bool) -> laravel::Result<ResolvedStatus> {
        // A value this version can't read counts as a miss.
        if check_cache && let Ok(Some(status)) = cache::get::<ResolvedStatus>(CACHE_KEY).await {
            return Ok(status);
        }

        let Some(id) = License::query().latest(License::created).value(License::id).await? else {
            return Ok(ResolvedStatus {
                status: Status::NoLicense,
                license_id: None,
            });
        };

        // A key no APP_KEY decrypts has been tampered with (PHP's `DecryptException`). The model
        // can't load such a row, so check the stored payload first.
        let payload: Option<String> = db::table("licenses").filter(col("id").eq(id)).value("key").await?;
        if payload.is_none_or(|payload| laravel::crypt::decrypt_string(&payload).is_err()) {
            return Self::cache(ResolvedStatus::new(Status::Invalid, id)).await;
        }

        match Self::validate(id).await {
            Ok(license) => Self::cache(ResolvedStatus::new(Status::Valid, license.id)).await,
            Err(Failure::Rejected) => Self::cache(ResolvedStatus::new(Status::Invalid, id)).await,
            Err(Failure::Unreachable(error)) => {
                tracing::error!(error = %error, "Failed to validate the license");
                let status = ResolvedStatus::new(Status::Unknown, id);
                // Cached only briefly: the validation service is expected back, and until it is,
                // every uncached call blocks the request for the full HTTP timeout.
                cache::put(CACHE_KEY, status, 15.minutes()).await?;
                Ok(status)
            }
            Err(Failure::Other(error)) => {
                tracing::error!(error = %error, "Failed to validate the license");
                Ok(ResolvedStatus::new(Status::Unknown, id))
            }
        }
    }

    async fn cache(status: ResolvedStatus) -> laravel::Result<ResolvedStatus> {
        cache::put(CACHE_KEY, status, 1.week()).await?;
        Ok(status)
    }

    /// `ValidateLicenseRequest`, then `updateOrCreateLicenseFromApiResponseBody`.
    async fn validate(id: i64) -> Result<License, Failure> {
        let license = License::find(id)
            .await
            .map_err(Failure::Other)?
            .ok_or_else(|| Failure::Other(laravel::Error::msg("the license disappeared")))?;
        let instance = license
            .decoded_instance()
            .ok_or_else(|| Failure::Other(laravel::Error::msg("the license has no instance")))?;

        let connector = Connector::lemon_squeezy();
        let request = connector.post("licenses/validate").form([
            ("license_key", license.key.0.as_str()),
            ("instance_id", instance.id.as_str()),
        ]);
        let body: Value = match connector.send(request).await {
            Ok(response) => response.json().map_err(|error| Failure::Other(error.into()))?,
            Err(HttpError::Status(response)) if matches!(response.status().as_u16(), 400 | 404) => {
                return Err(Failure::Rejected);
            }
            Err(error) => return Err(Failure::Unreachable(error.into())),
        };

        update_or_create_from_api_response(&body).await.map_err(Failure::Other)
    }
}

/// Why validating a license gave no license back.
enum Failure {
    /// The API answered 400 or 404: the license isn't valid.
    Rejected,
    /// Any other HTTP error, or no answer at all (PHP's `RequestException` and
    /// `FatalRequestException`).
    Unreachable(laravel::Error),
    /// Anything else, such as a body that isn't a license (PHP's other `Throwable`s).
    Other(laravel::Error),
}

/// `updateOrCreateLicenseFromApiResponseBody`: the license whose hash is the key's, created or
/// updated with the API's key, instance, customer and dates.
async fn update_or_create_from_api_response(body: &Value) -> laravel::Result<License> {
    let malformed = || laravel::Error::msg("the license API's answer isn't a license");
    let text = |value: &Value| value.as_str().map(ToOwned::to_owned).ok_or_else(malformed);
    let time = |value: &Value| value.as_str().and_then(parse_license_time).ok_or_else(malformed);
    let optional_time = |value: &Value| match value {
        Value::Null => Ok(None),
        value => time(value).map(Some),
    };

    let key = text(&body["license_key"]["key"])?;
    let instance = LicenseInstance {
        id: text(&body["instance"]["id"])?,
        name: text(&body["instance"]["name"])?,
        created_at: time(&body["instance"]["created_at"])?,
    }
    .to_column();
    let meta = &body["meta"];
    let meta = LicenseMeta {
        customer_id: match &meta["customer_id"] {
            Value::String(id) => id.clone(),
            Value::Number(id) => id.to_string(),
            _ => return Err(malformed()),
        },
        customer_name: text(&meta["customer_name"])?,
        customer_email: text(&meta["customer_email"])?,
    }
    .to_column();
    let created = time(&body["license_key"]["created_at"])?;
    let expires_at = optional_time(&body["license_key"]["expires_at"])?;

    let salt = laravel::config().app.key.clone().unwrap_or_default();
    let hash = crate::helpers::lower_hex(&Sha1::digest(format!("{key}{salt}")));

    match License::query().filter(License::hash.eq(hash.as_str())).first().await? {
        Some(mut license) => {
            update!(license {
                key: SerializedString(key),
                instance: Some(instance),
                meta: Some(meta),
                created: Some(created),
                expires_at: expires_at,
            })
            .await?;
            Ok(license)
        }
        None => {
            create!(License {
                key: SerializedString(key),
                hash: hash,
                instance: instance,
                meta: meta,
                created: created,
                expires_at: expires_at,
            })
            .await
        }
    }
}
