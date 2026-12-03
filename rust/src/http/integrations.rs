//! Port of the Saloon connectors in `app/Http/Integrations`: the shared base every outgoing
//! integration client builds on.
//!
//! A [`Connector`] holds a service's base URL, its default headers and query authentication, and
//! which failed responses count as errors. Build a request from it with [`Connector::get`] and
//! friends (paths are relative to the base URL, as Saloon joins them), then send it with
//! [`Connector::send`]. Requests go through the application's HTTP client, so `client::fake()`
//! answers them in tests; `app::testing::http_fixture` turns a PHP fixture under
//! `tests/fixtures/<service>/` into a fake response.
//!
//! The MusicBrainz and Last.fm connectors, with their rate limiting and request signing, are in
//! the submodules; Spotify's client is `crate::services::spotify`.

pub mod lastfm;
pub mod listenbrainz;
pub mod musicbrainz;

use laravel::http::Method;
use laravel::http::client::{self, Error, PendingRequest, Response};

use crate::config::integrations::{IPinfo, ITunes, Lastfm, ListenBrainz, MusicBrainz, Ticketmaster};
use crate::helpers::koel_user_agent;

/// Which responses [`Connector::send`] turns into [`Error::Status`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Throws {
    /// Saloon's default: every response is `Ok`, whatever its status.
    Never,
    /// Saloon's `AlwaysThrowOnErrors`: every `4xx` and `5xx`.
    OnErrors,
    /// koel's `OnlyThrowsOnServerErrorsAndRateLimits`: `5xx` and `429`. A `404` is a normal
    /// answer, such as "this artist has no page".
    OnServerErrorsAndRateLimits,
}

impl Throws {
    /// The response, or an [`Error::Status`] holding it when this policy counts it as failed.
    ///
    /// # Errors
    ///
    /// Fails when the status is one this policy throws on.
    pub fn check(self, response: Response) -> Result<Response, Error> {
        let failed = match self {
            Self::Never => false,
            Self::OnErrors => response.failed(),
            Self::OnServerErrorsAndRateLimits => response.server_error() || response.status() == 429,
        };

        if failed {
            Err(Error::Status(Box::new(response)))
        } else {
            Ok(response)
        }
    }
}

#[derive(Clone, Debug)]
pub struct Connector {
    template: PendingRequest,
    throws: Throws,
}

impl Connector {
    /// A connector that accepts JSON, as every koel connector does (Saloon's `AcceptsJson` or an
    /// `Accept: application/json` default header).
    pub fn new(base_url: &str, throws: Throws) -> Self {
        Self {
            template: client::base_url(base_url).accept_json(),
            throws,
        }
    }

    /// Send this header with every request.
    #[must_use]
    pub fn header(mut self, name: &str, value: impl AsRef<str>) -> Self {
        self.template = self.template.header(name, value);
        self
    }

    /// Saloon's `QueryAuthenticator`: add `name=value` to every request's query. Like PHP's
    /// `http_build_query`, which drops `null`, an unset value adds nothing.
    #[must_use]
    pub fn query_auth(mut self, name: &str, value: Option<&str>) -> Self {
        if let Some(value) = value {
            self.template = self.template.query([(name, value)]);
        }
        self
    }

    pub fn get(&self, path: &str) -> PendingRequest {
        self.request(Method::GET, path)
    }

    pub fn post(&self, path: &str) -> PendingRequest {
        self.request(Method::POST, path)
    }

    /// A request to `path`, relative to the base URL, with this connector's headers and query.
    pub fn request(&self, method: Method, path: &str) -> PendingRequest {
        self.template.request(method, path)
    }

    /// Send a request built from this connector, applying its [`Throws`] policy.
    ///
    /// # Errors
    ///
    /// Fails when no response arrives, or with [`Error::Status`] when the policy throws on it.
    pub async fn send(&self, request: PendingRequest) -> Result<Response, Error> {
        self.throws.check(request.send().await?)
    }

    pub fn musicbrainz() -> Self {
        Self::new("https://musicbrainz.org/ws/2", Throws::OnServerErrorsAndRateLimits)
            .header("user-agent", musicbrainz_user_agent())
    }

    pub fn cover_art_archive() -> Self {
        Self::new("https://coverartarchive.org", Throws::Never).header("user-agent", musicbrainz_user_agent())
    }

    /// Without the API key and signature, which the Last.fm client adds per request.
    pub fn lastfm() -> Self {
        Self::new(&laravel::config().section::<Lastfm>().endpoint, Throws::Never)
    }

    pub fn listenbrainz() -> Self {
        Self::new(&laravel::config().section::<ListenBrainz>().endpoint, Throws::Never)
    }

    /// YouTube takes the key from its caller: `YOUTUBE_API_KEY` or the one saved in settings.
    pub fn youtube(api_key: &str) -> Self {
        Self::new("https://www.googleapis.com/youtube/v3", Throws::Never).query_auth("key", Some(api_key))
    }

    pub fn itunes() -> Self {
        Self::new(&laravel::config().section::<ITunes>().endpoint, Throws::OnErrors)
    }

    pub fn ticketmaster() -> Self {
        let config = laravel::config();
        let ticketmaster = config.section::<Ticketmaster>();

        Self::new(&ticketmaster.endpoint, Throws::OnErrors).query_auth("apikey", ticketmaster.key.as_deref())
    }

    pub fn ipinfo() -> Self {
        let config = laravel::config();
        let ipinfo = config.section::<IPinfo>();

        Self::new(&ipinfo.endpoint, Throws::OnErrors).query_auth("token", ipinfo.token.as_deref())
    }

    /// `LemonSqueezyConnector`: koel's license API, which every failed response throws on.
    pub fn lemon_squeezy() -> Self {
        Self::new(
            &laravel::config().section::<crate::config::koel::Koel>().license_api_url,
            Throws::OnErrors,
        )
    }

    pub fn wikidata() -> Self {
        Self::new("https://www.wikidata.org/wiki/", Throws::OnServerErrorsAndRateLimits)
            .header("user-agent", koel_user_agent())
    }

    pub fn wikipedia() -> Self {
        Self::new(
            "https://en.wikipedia.org/api/rest_v1/",
            Throws::OnServerErrorsAndRateLimits,
        )
        .header("user-agent", koel_user_agent())
    }
}

/// PHP's `MusicBrainzService::userAgent()`: `MUSICBRAINZ_USER_AGENT`, or `koel_user_agent()`
/// when it's empty.
pub fn musicbrainz_user_agent() -> String {
    laravel::config()
        .section::<MusicBrainz>()
        .user_agent
        .clone()
        .filter(|user_agent| !user_agent.is_empty())
        .unwrap_or_else(koel_user_agent)
}
