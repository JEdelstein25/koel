//! Port of `App\Services\Geolocation\IPinfoService`, koel's only `GeolocationService`: the country
//! of an IP address from IPinfo's lite API.

use laravel::cache;
use laravel::prelude::*;
use serde_json::Value;

use crate::config::integrations::IPinfo;
use crate::helpers::{cache_key, php};
use crate::http::integrations::Connector;

/// What Laravel's `rememberForever` means here: ten years, in seconds.
const FOREVER_SECONDS: i64 = 315_360_000;

/// `IPinfoService::used()`: whether `IPINFO_TOKEN` is set.
pub fn used() -> bool {
    laravel::config()
        .section::<IPinfo>()
        .token
        .as_deref()
        .is_some_and(php::truthy)
}

/// The ISO country code IPinfo gives the address, remembered forever (an empty one too), or
/// `None` without a token.
///
/// # Errors
///
/// Fails when IPinfo answers with an error or can't be reached, which PHP doesn't rescue either.
pub async fn country_code_from_ip(ip: &str) -> laravel::Result<Option<String>> {
    if !used() {
        return Ok(None);
    }

    let key = cache_key(&[&"IP to country code", &ip]);
    if let Some(code) = cache::get::<String>(&key).await? {
        return Ok(Some(code));
    }

    let connector = Connector::ipinfo();
    let data: Value = connector.send(connector.get(&format!("lite/{ip}"))).await?.json()?;
    // `IpInfoLiteData`: `$json['country_code'] ?? ''`.
    let code = match &data["country_code"] {
        Value::Null => String::new(),
        Value::String(code) => code.clone(),
        other => other.to_string(),
    };

    cache::put(&key, &code, FOREVER_SECONDS.seconds()).await?;
    Ok(Some(code))
}
