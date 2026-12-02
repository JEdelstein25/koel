//! Third-party services from config/services.php that more than one section uses.

use laravel::config::Section;

/// Google sign-in (`services.google`): `SSO_GOOGLE_*`.
#[derive(Clone, Debug, Section)]
pub struct GoogleSso {
    #[env("SSO_GOOGLE_CLIENT_ID")]
    pub client_id: Option<String>,
    #[env("SSO_GOOGLE_CLIENT_SECRET")]
    pub client_secret: Option<String>,
    /// The Google Workspace domain users must belong to.
    #[env("SSO_GOOGLE_HOSTED_DOMAIN")]
    pub hosted_domain: Option<String>,
}

/// OpenID Connect sign-in (`services.oidc`): `SSO_OIDC_*`.
#[derive(Clone, Debug, Section)]
pub struct OpenIdConnectSso {
    /// The provider's issuer URL, whose `.well-known/openid-configuration` names its endpoints.
    #[env("SSO_OIDC_ISSUER")]
    pub issuer: Option<String>,
    #[env("SSO_OIDC_CLIENT_ID")]
    pub client_id: Option<String>,
    #[env("SSO_OIDC_CLIENT_SECRET")]
    pub client_secret: Option<String>,
    #[env("SSO_OIDC_BUTTON_LABEL", default = "OpenID Connect")]
    pub button_label: String,
}

#[derive(Clone, Debug, Section)]
pub struct Gravatar {
    #[env("GRAVATAR_URL", default = "https://www.gravatar.com/avatar")]
    pub url: String,
    /// The image Gravatar shows for an email without an avatar: a keyword or an image URL.
    #[env("GRAVATAR_DEFAULT", default = "robohash")]
    pub default: String,
}
