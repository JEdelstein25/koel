//! `App\Services\SettingService`'s branding read and the `koel_branding()` helper. Settings
//! themselves are [`Setting::get`] and [`Setting::set`]; the AI settings belong to section #8.

use serde_json::Value;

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
