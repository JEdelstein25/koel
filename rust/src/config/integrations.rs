//! The third-party services of config/koel.php's `services`, with the same env vars and defaults.
//! The endpoints PHP hardcodes there are constants on the connectors in
//! [`crate::http::integrations`].

use laravel::config::{Env, Section};

#[derive(Clone, Debug, Section)]
pub struct MusicBrainz {
    #[env("USE_MUSICBRAINZ", default = true)]
    pub enabled: bool,
    /// The `User-Agent` MusicBrainz and the Cover Art Archive get, instead of `koel_user_agent()`.
    #[env("MUSICBRAINZ_USER_AGENT")]
    pub user_agent: Option<String>,
}

#[derive(Clone, Debug, Section)]
pub struct YouTube {
    #[env("YOUTUBE_API_KEY")]
    pub key: Option<String>,
}

#[derive(Clone, Debug, Section)]
pub struct Lastfm {
    #[env("LASTFM_API_KEY")]
    pub key: Option<String>,
    #[env("LASTFM_API_SECRET")]
    pub secret: Option<String>,
    /// Fixed in PHP. `LASTFM_ENDPOINT` replaces it only so the parity check's fake Last.fm can answer,
    /// as [`Ticketmaster::endpoint`].
    #[env("LASTFM_ENDPOINT", default = "https://ws.audioscrobbler.com/2.0")]
    pub endpoint: String,
}

#[derive(Clone, Debug, Section)]
pub struct ListenBrainz {
    #[env("LISTENBRAINZ_API_ENDPOINT", default = "https://api.listenbrainz.org")]
    pub endpoint: String,
}

#[derive(Clone, Debug, Section)]
pub struct Spotify {
    #[env("SPOTIFY_CLIENT_ID")]
    pub client_id: Option<String>,
    #[env("SPOTIFY_CLIENT_SECRET")]
    pub client_secret: Option<String>,
}

#[derive(Clone, Debug, Section)]
pub struct ITunes {
    #[env("USE_ITUNES", default = true)]
    pub enabled: bool,
    /// Fixed in PHP; no env var sets it.
    #[env(with = itunes_affiliate_id)]
    pub affiliate_id: String,
    /// Fixed in PHP. `ITUNES_ENDPOINT` replaces it only so the parity check's fixture server can answer the
    /// Apple Podcasts lookup; `verify/php-router.php` gives PHP the same variable there.
    #[env("ITUNES_ENDPOINT", default = "https://itunes.apple.com")]
    pub endpoint: String,
}

#[derive(Clone, Debug, Section)]
pub struct Ticketmaster {
    #[env("TICKETMASTER_API_KEY")]
    pub key: Option<String>,
    /// Fixed in PHP. `TICKETMASTER_ENDPOINT` replaces it only so the parity check's fake Ticketmaster can answer;
    /// `verify/php-router.php` gives PHP the same variable there.
    #[env("TICKETMASTER_ENDPOINT", default = "https://app.ticketmaster.com/discovery/v2")]
    pub endpoint: String,
    /// `TICKETMASTER_DEFAULT_COUNTRY_CODE`, or `US` when it's empty or unset.
    #[env(with = ticketmaster_default_country_code)]
    pub default_country_code: String,
}

#[derive(Clone, Debug, Section)]
pub struct IPinfo {
    #[env("IPINFO_TOKEN")]
    pub token: Option<String>,
    /// Fixed in PHP. `IPINFO_ENDPOINT` replaces it only for the parity check's fake IPinfo, as
    /// [`Ticketmaster::endpoint`].
    #[env("IPINFO_ENDPOINT", default = "https://api.ipinfo.io")]
    pub endpoint: String,
}

fn itunes_affiliate_id(_env: &Env) -> Option<String> {
    Some("1000lsGu".into())
}

fn ticketmaster_default_country_code(env: &Env) -> Option<String> {
    Some(
        env.get::<String>("TICKETMASTER_DEFAULT_COUNTRY_CODE")
            .filter(|code| !code.is_empty())
            .unwrap_or_else(|| "US".into()),
    )
}
