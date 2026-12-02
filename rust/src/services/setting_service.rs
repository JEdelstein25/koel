//! `App\Services\SettingService`: the branding read and the `koel_branding()` helper, and the AI
//! settings (`getAiSettings`, `updateAiSettings`, with `App\Values\AiSettings`). Settings
//! themselves are [`Setting::get`] and [`Setting::set`]. An organization's AI settings live in its
//! `ai` setting as `{"enabled", "provider", "api_key"}`, the key as PHP's `Crypt::encryptString`,
//! so each backend reads what the other saved.

use serde_json::{Value, json};

use crate::ai::Lab;
use crate::helpers::php;
use crate::media::image::ImageStorage;
use crate::models::{Organization, Setting};
use crate::repositories::organizations;
use crate::services::license;
use crate::values::Branding;

/// `getBranding`: on Plus, the organization's `branding` setting; on Community, only the app
/// name, even when a (downgraded) install still has the setting.
pub async fn get_branding(organization: &Organization) -> laravel::Result<Branding> {
    if !license::is_plus().await? {
        return Ok(Branding::make(Some(&laravel::config().app.name), None, None));
    }

    // PHP's `Arr::wrap`: a missing setting is an empty array, a scalar one has no keys koel reads.
    let setting = Setting::get("branding", Some(organization)).await?;

    Ok(Branding::from_array(&setting.unwrap_or(Value::Null)))
}

/// `koel_branding()`: the branding of the organization the request is for.
pub async fn koel_branding() -> laravel::Result<Branding> {
    get_branding(&organizations::get_requested_organization().await?).await
}

const AI: &str = "ai";

/// `App\Values\AiSettings`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AiSettings {
    pub enabled: bool,
    pub provider: Option<Lab>,
    /// The decrypted key; `None` when there is none, it's falsy to PHP, or it doesn't decrypt.
    pub api_key: Option<String>,
}

impl AiSettings {
    pub fn is_usable(&self) -> bool {
        self.enabled && self.provider.is_some() && self.api_key.is_some()
    }

    /// `toArrayWithoutApiKey()`.
    pub fn to_array_without_api_key(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "provider": self.provider.map(Lab::value),
            "has_api_key": self.api_key.is_some(),
        })
    }
}

/// `getAiSettings`.
pub async fn get_ai_settings(organization: &Organization) -> laravel::Result<AiSettings> {
    // `Arr::wrap`: anything but an object has none of the keys.
    let stored = match Setting::get(AI, Some(organization)).await? {
        Some(Value::Object(fields)) => fields,
        _ => Default::default(),
    };
    let field = |name: &str| stored.get(name).filter(|value| !value.is_null());

    let provider = match field("provider") {
        Some(Value::String(value)) => Lab::from_value(value),
        _ => None,
    };
    let api_key = match field("api_key").filter(|value| php::truthy_value(value)) {
        Some(encrypted) => decrypt_api_key(encrypted),
        None => None,
    };

    Ok(AiSettings {
        enabled: field("enabled").is_some_and(php::truthy_value),
        provider,
        api_key: api_key.filter(|key| php::truthy(key)),
    })
}

fn decrypt_api_key(encrypted: &Value) -> Option<String> {
    let decrypted = match encrypted {
        Value::String(encrypted) => laravel::crypt::decrypt_string(encrypted).ok(),
        _ => None,
    };
    if decrypted.is_none() {
        tracing::warn!("The stored AI API key could not be decrypted, most likely because APP_KEY changed.");
    }
    decrypted
}

/// `updateAiSettings`: `api_key` is a new key, or `None` to keep the stored one; a changed
/// provider drops the stored key.
pub async fn update_ai_settings(
    organization: &Organization,
    enabled: bool,
    provider: Lab,
    api_key: Option<&str>,
) -> laravel::Result<()> {
    let current = get_ai_settings(organization).await?;
    let api_key = match api_key {
        Some(key) => Some(key.to_owned()),
        None if current.provider == Some(provider) => current.api_key,
        None => None,
    };
    let api_key = match api_key.filter(|key| php::truthy(key)) {
        Some(key) => Some(laravel::crypt::encrypt_string(&key)?),
        None => None,
    };

    Setting::set(
        AI,
        json!({ "enabled": enabled, "provider": provider.value(), "api_key": api_key }),
        Some(organization),
    )
    .await
}

/// `updateBranding`: renames the organization's branding and sets its logo and cover. A logo or
/// cover other than the current URL is stored as a new image, the current URL is kept, and an
/// empty one is removed.
pub async fn update_branding(
    organization: &Organization,
    name: &str,
    logo: Option<&str>,
    cover: Option<&str>,
) -> laravel::Result<()> {
    let current = get_branding(organization).await?;
    let storage = laravel::resolve::<ImageStorage>().await?;

    let logo = branding_image(&storage, logo, current.logo.as_deref()).await?;
    let cover = branding_image(&storage, cover, current.cover.as_deref()).await?;

    let branding = Branding::new(name.to_owned(), logo.as_deref(), cover.as_deref());
    Setting::set("branding", &branding, Some(organization)).await
}

/// A branding image as `updateBranding` sets it: none when falsy, the current URL kept, and
/// anything else stored, as its new file name.
async fn branding_image(
    storage: &ImageStorage,
    image: Option<&str>,
    current: Option<&str>,
) -> laravel::Result<Option<String>> {
    Ok(match image.filter(|image| php::truthy(image)) {
        Some(image) if Some(image) != current => Some(storage.store_image(image, None, None).await?),
        image => image.map(str::to_owned),
    })
}

/// `updateMediaPath`: stores the path, canonicalized, as the `media_path` setting and returns it.
pub async fn update_media_path(path: &str) -> laravel::Result<String> {
    let path = canonicalize_media_path(path);
    Setting::set("media_path", &path, None).await?;

    Ok(path)
}

/// `SettingService::canonicalizeMediaPath`: single separators, no trailing one, and the real
/// path when there is one.
fn canonicalize_media_path(path: &str) -> String {
    let mut collapsed = String::with_capacity(path.len());
    for character in path
        .chars()
        .map(|character| if character == '\\' { '/' } else { character })
    {
        if !(character == '/' && collapsed.ends_with('/')) {
            collapsed.push(character);
        }
    }

    if collapsed == "/" {
        return collapsed;
    }

    let trimmed = collapsed.trim_end_matches('/');
    std::fs::canonicalize(trimmed).map_or_else(|_| trimmed.to_owned(), |real| real.to_string_lossy().into_owned())
}
