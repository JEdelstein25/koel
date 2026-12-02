//! Google and OpenID Connect sign-in, as Laravel Socialite's `GoogleProvider` and koel's
//! `App\Socialite\OpenIDConnect\Provider` run it: the authorization URL with a state the caller
//! keeps in the session, then the code exchanged for an access token and the profile read from the
//! provider's user info endpoint.
//!
//! Laravel Rust's `auth::social` isn't used: it adds PKCE and orders the authorization URL's
//! parameters its own way, so its redirect can't answer like PHP's, and sending its code verifier
//! to a provider that saw no challenge isn't something every provider accepts. Errors are plain
//! errors, which answer 500 as Socialite's exceptions do in PHP.

use std::time::Duration;

use laravel::http::client;
use serde_json::Value;

use crate::config::services::{GoogleSso, OpenIdConnectSso};
use crate::helpers::php::urlencode;
use crate::services::license;
use crate::services::user_service::SsoUser;

/// The OpenID Connect provider's connect and request timeouts in PHP; the client takes one.
const OIDC_TIMEOUT: Duration = Duration::from_secs(10);

/// A provider koel signs users in with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Google,
    OpenIdConnect,
}

impl Provider {
    /// The `users.sso_provider` value (`SsoUser::fromSocialite`'s second argument).
    pub fn label(self) -> &'static str {
        match self {
            Self::Google => "Google",
            Self::OpenIdConnect => "OpenID Connect",
        }
    }

    fn callback_path(self) -> &'static str {
        match self {
            Self::Google => "/auth/google/callback",
            Self::OpenIdConnect => "/auth/oidc/callback",
        }
    }

    fn scopes(self) -> &'static str {
        match self {
            Self::Google => "openid profile email",
            Self::OpenIdConnect => "openid email profile",
        }
    }

    fn credentials(self) -> (Option<String>, Option<String>) {
        let config = laravel::config();
        match self {
            Self::Google => {
                let google = config.section::<GoogleSso>();
                (google.client_id.clone(), google.client_secret.clone())
            }
            Self::OpenIdConnect => {
                let oidc = config.section::<OpenIdConnectSso>();
                (oidc.client_id.clone(), oidc.client_secret.clone())
            }
        }
    }

    /// The authorization, token and user info endpoints: Google's are fixed, an OpenID Connect
    /// provider's come from its discovery document, fetched on every request as PHP fetches it once
    /// per provider instance.
    async fn endpoints(self) -> laravel::Result<Endpoints> {
        match self {
            Self::Google => Ok(Endpoints {
                authorization: "https://accounts.google.com/o/oauth2/auth".into(),
                token: Some("https://www.googleapis.com/oauth2/v4/token".into()),
                user_info: Some("https://www.googleapis.com/oauth2/v3/userinfo?prettyPrint=false".into()),
            }),
            Self::OpenIdConnect => {
                let issuer = laravel::config()
                    .section::<OpenIdConnectSso>()
                    .issuer
                    .clone()
                    .unwrap_or_default();
                let base = if issuer.ends_with('/') {
                    issuer
                } else {
                    format!("{issuer}/")
                };
                let discovery: Value = client::get(format!("{base}.well-known/openid-configuration"))
                    .timeout(OIDC_TIMEOUT)
                    .ensure_successful()
                    .send()
                    .await
                    .and_then(|response| response.json())?;
                let endpoint = |name: &str| discovery.get(name).and_then(Value::as_str).map(str::to_owned);

                Ok(Endpoints {
                    authorization: endpoint("authorization_endpoint").unwrap_or_default(),
                    token: endpoint("token_endpoint"),
                    user_info: endpoint("userinfo_endpoint"),
                })
            }
        }
    }
}

struct Endpoints {
    authorization: String,
    token: Option<String>,
    user_info: Option<String>,
}

/// Socialite's `redirect()` URL for the state: the authorization endpoint with `client_id`,
/// `redirect_uri`, `scope`, `response_type` and `state` in PHP's `http_build_query` order and
/// encoding (an unset client ID is left out, as PHP leaves out nulls), then Google's `hd` when a
/// hosted domain is set.
pub async fn authorization_url(provider: Provider, state: &str) -> laravel::Result<String> {
    let endpoints = provider.endpoints().await?;
    let (client_id, _) = provider.credentials();
    let redirect_uri = crate::http::url(provider.callback_path());

    let mut fields = Vec::new();
    if let Some(client_id) = &client_id {
        fields.push(("client_id", client_id.as_str()));
    }
    fields.extend([
        ("redirect_uri", redirect_uri.as_str()),
        ("scope", provider.scopes()),
        ("response_type", "code"),
        ("state", state),
    ]);
    let hosted_domain = hosted_domain();
    if provider == Provider::Google
        && let Some(domain) = &hosted_domain
    {
        fields.push(("hd", domain.as_str()));
    }

    Ok(format!("{}?{}", endpoints.authorization, build_query(&fields)))
}

/// Socialite's `user()` after the state check: exchanges the callback's code for an access token,
/// reads the profile and maps it to an [`SsoUser`]. Fails, as PHP's `SsoUser` does with a
/// `TypeError`, when the profile has no ID, name or email (an OpenID Connect email counts only when
/// `email_verified` is `true`), and refuses a Google account outside the hosted domain.
pub async fn user(provider: Provider, code: Option<&str>) -> laravel::Result<SsoUser> {
    let endpoints = provider.endpoints().await?;
    let (client_id, client_secret) = provider.credentials();
    let redirect_uri = crate::http::url(provider.callback_path());

    let mut fields = vec![("grant_type", "authorization_code".to_owned())];
    fields.extend(client_id.map(|id| ("client_id", id)));
    fields.extend(client_secret.map(|secret| ("client_secret", secret)));
    fields.extend(code.map(|code| ("code", code.to_owned())));
    fields.push(("redirect_uri", redirect_uri));

    let token_url = endpoints
        .token
        .ok_or_else(|| laravel::Error::msg(format!("{} has no token endpoint.", provider.label())))?;
    let mut request = client::post(token_url).accept_json().form(fields).ensure_successful();
    if provider == Provider::OpenIdConnect {
        request = request.timeout(OIDC_TIMEOUT);
    }
    let token: Value = request.send().await.and_then(|response| response.json())?;
    let access_token = token
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or_else(|| laravel::Error::msg(format!("{} returned no access token.", provider.label())))?;

    let user_info_url = endpoints
        .user_info
        .ok_or_else(|| laravel::Error::msg(format!("{} has no user info endpoint.", provider.label())))?;
    let mut request = client::get(user_info_url)
        .accept_json()
        .token(access_token)
        .ensure_successful();
    if provider == Provider::OpenIdConnect {
        request = request.timeout(OIDC_TIMEOUT);
    }
    let claims: Value = request.send().await.and_then(|response| response.json())?;

    if provider == Provider::Google
        && let Some(domain) = hosted_domain()
        && claims.get("hd").and_then(Value::as_str) != Some(domain.as_str())
    {
        laravel::abort!(403, "Only accounts of {domain} may sign in.");
    }

    map_user(provider, &claims).ok_or_else(|| {
        laravel::Error::msg(format!(
            "{}'s profile lacks an ID, a name or an email.",
            provider.label()
        ))
    })
}

/// The profile's fields as Socialite maps them, coerced to strings as PHP's `SsoUser` constructor
/// does, or `None` where it throws.
fn map_user(provider: Provider, claims: &Value) -> Option<SsoUser> {
    let name = match provider {
        Provider::Google => claims.get("name"),
        // The first of these that is filled; with none, PHP's `Arr::get($user, null)` is the whole
        // array, which `SsoUser` refuses.
        Provider::OpenIdConnect => ["name", "preferred_username", "email", "sub"]
            .into_iter()
            .find_map(|key| claims.get(key).filter(|value| filled(value)))
            .or(Some(claims)),
    };
    let email = match provider {
        Provider::Google => claims.get("email"),
        Provider::OpenIdConnect => claims
            .get("email")
            .filter(|_| claims.get("email_verified") == Some(&Value::Bool(true))),
    };
    let avatar = match claims.get("picture") {
        None | Some(Value::Null) => None,
        Some(picture) => Some(php_string(picture)?),
    };

    Some(SsoUser {
        provider: provider.label().to_owned(),
        id: php_string(claims.get("sub")?)?,
        email: php_string(email?)?,
        name: php_string(name?)?,
        avatar,
    })
}

/// Laravel's `filled()`.
fn filled(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(text) => !text.trim().is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::Bool(_) | Value::Number(_) => true,
    }
}

/// A scalar as PHP's coercive typing passes it to a `string` parameter, or `None` for what it
/// refuses with a `TypeError`.
fn php_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(true) => Some("1".into()),
        Value::Bool(false) => Some(String::new()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

fn hosted_domain() -> Option<String> {
    laravel::config()
        .section::<GoogleSso>()
        .hosted_domain
        .clone()
        .filter(|domain| !domain.is_empty())
}

/// `http_build_query($fields, '', '&', PHP_QUERY_RFC1738)`.
fn build_query(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(name, value)| format!("{}={}", urlencode(name), urlencode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// `collect_sso_providers()`: the providers the login form offers. None in Community; Google only
/// with a hosted domain, as in PHP.
pub async fn collect_sso_providers() -> laravel::Result<Vec<&'static str>> {
    if license::is_community().await? {
        return Ok(Vec::new());
    }

    let config = laravel::config();
    let set = |value: &Option<String>| value.as_deref().is_some_and(|value| !value.is_empty());
    let google = config.section::<GoogleSso>();
    let oidc = config.section::<OpenIdConnectSso>();

    let mut providers = Vec::new();
    if set(&google.client_id) && set(&google.client_secret) && set(&google.hosted_domain) {
        providers.push(Provider::Google.label());
    }
    if set(&oidc.issuer) && set(&oidc.client_id) && set(&oidc.client_secret) {
        providers.push(Provider::OpenIdConnect.label());
    }

    Ok(providers)
}
