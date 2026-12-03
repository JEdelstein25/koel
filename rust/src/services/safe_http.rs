//! Port of `App\Services\Network\SafeHttp` and `App\Exceptions\UnsafeUrlException`: an HTTP
//! client for URLs that come from outside the trust boundary, such as podcast feeds, cover art,
//! and radio stations.
//!
//! Both halves of the SSRF threat model hold on every request, including each redirect hop:
//!
//! - Redirects: the client follows redirects itself, up to five, and resolves and checks each
//!   target's host before connecting to it.
//! - DNS rebinding: each hop's connection is pinned to the addresses that were checked, and the
//!   transport refuses any other lookup, so DNS can't answer differently between check and connect.

use std::fmt;
use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use laravel::container::singleton;
use laravel::http::Method;
use laravel::http::client::reqwest::dns::{Name, Resolve, Resolving};
use laravel::http::client::reqwest::redirect::Policy;
use laravel::http::client::reqwest::{StatusCode, Url};
use laravel::http::client::{self, PendingRequest, Response, StreamedResponse};
use laravel::stream::TryStreamExt;
use tokio::io::AsyncWriteExt;

use super::network::{Network, checked_host, unwrap_ipv6_literal};

/// Guzzle's default, which the PHP app uses.
const MAX_REDIRECTS: usize = 5;

#[derive(Debug)]
pub enum SafeHttpError {
    /// A URL, the first or a redirect target, isn't HTTP(S) or doesn't resolve only to public
    /// addresses. PHP's `UnsafeUrlException`.
    UnsafeUrl {
        url: String,
    },
    /// A redirect couldn't be followed: too many, or a `Location` that isn't an HTTP(S) URL.
    Redirect {
        url: String,
        reason: &'static str,
    },
    Http(client::Error),
    Io(io::Error),
}

impl fmt::Display for SafeHttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsafeUrl { url } => {
                write!(f, "Refusing to fetch URL that does not resolve to a public host: {url}")
            }
            Self::Redirect { url, reason } => write!(f, "Couldn't follow the redirect from {url}: {reason}"),
            Self::Http(error) => error.fmt(f),
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for SafeHttpError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Http(error) => Some(error),
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<client::Error> for SafeHttpError {
    fn from(error: client::Error) -> Self {
        Self::Http(error)
    }
}

impl From<io::Error> for SafeHttpError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Requests go through the application's HTTP client, so `client::fake()` answers them in tests.
/// Like Laravel's `Http` in PHP, a `4xx` or `5xx` response is still `Ok`.
///
/// Configure headers and the timeout with [`with_headers`](Self::with_headers) and
/// [`timeout`](Self::timeout), then use [`send`](Self::send) or [`stream`](Self::stream) as a
/// plain client, or the shorthands that mirror the PHP methods.
#[derive(Clone)]
pub struct SafeHttp {
    network: Arc<Network>,
    headers: Vec<(String, String)>,
    timeout: Option<Duration>,
    connect_timeout: Option<Duration>,
}

#[singleton]
async fn safe_http() -> laravel::Result<SafeHttp> {
    Ok(SafeHttp::new(laravel::resolve::<Network>().await?.into()))
}

impl SafeHttp {
    pub fn new(network: Arc<Network>) -> Self {
        Self {
            network,
            headers: Vec::new(),
            timeout: None,
            connect_timeout: None,
        }
    }

    /// A copy that sends these headers with every request, redirects included.
    #[must_use]
    pub fn with_headers<K: Into<String>, V: Into<String>>(&self, headers: impl IntoIterator<Item = (K, V)>) -> Self {
        let mut safe_http = self.clone();
        safe_http
            .headers
            .extend(headers.into_iter().map(|(name, value)| (name.into(), value.into())));
        safe_http
    }

    /// A copy whose requests each wait this long, rather than the client's default 30 seconds.
    #[must_use]
    pub fn timeout(&self, timeout: Duration) -> Self {
        Self {
            timeout: Some(timeout),
            ..self.clone()
        }
    }

    /// A copy whose connections each wait this long to establish.
    #[must_use]
    pub fn connect_timeout(&self, timeout: Duration) -> Self {
        Self {
            connect_timeout: Some(timeout),
            ..self.clone()
        }
    }

    pub async fn head(&self, url: &str) -> Result<Response, SafeHttpError> {
        self.send(Method::HEAD, url).await
    }

    pub async fn get(&self, url: &str) -> Result<Response, SafeHttpError> {
        self.send(Method::GET, url).await
    }

    /// GET the URL without reading its body, for large or endless bodies such as a live radio
    /// stream whose content type is all that's needed.
    pub async fn get_as_stream(&self, url: &str) -> Result<StreamedResponse, SafeHttpError> {
        self.stream(Method::GET, url).await
    }

    /// GET the URL and write its body to `sink`, whatever the status, which it returns.
    pub async fn download(&self, url: &str, sink: impl AsRef<Path>) -> Result<StatusCode, SafeHttpError> {
        let response = self.get_as_stream(url).await?;
        let status = response.status();
        let mut file = tokio::fs::File::create(sink).await?;
        let mut chunks = response.chunks();

        while let Some(chunk) = chunks.try_next().await? {
            file.write_all(&chunk).await?;
        }
        file.flush().await?;

        Ok(status)
    }

    /// Send a request with any method, reading the whole body. The response's
    /// [`url`](Response::url) is the URL after redirects.
    pub async fn send(&self, method: Method, url: &str) -> Result<Response, SafeHttpError> {
        self.follow(method, url, PendingRequest::send).await
    }

    /// Send a request with any method, returning as soon as the response headers arrive.
    pub async fn stream(&self, method: Method, url: &str) -> Result<StreamedResponse, SafeHttpError> {
        self.follow(method, url, PendingRequest::stream).await
    }

    async fn follow<R, F, Fut>(&self, mut method: Method, url: &str, send: F) -> Result<R, SafeHttpError>
    where
        R: Hop,
        F: Fn(PendingRequest) -> Fut,
        Fut: Future<Output = Result<R, client::Error>>,
    {
        let mut url = url.to_owned();

        for _ in 0..=MAX_REDIRECTS {
            let response = send(self.pinned(method.clone(), &url).await?).await?;
            let status = response.status();
            let Some(location) = response.header("location").filter(|_| status.is_redirection()) else {
                return Ok(response);
            };
            let redirect = |reason| SafeHttpError::Redirect {
                url: url.clone(),
                reason,
            };
            let next = Url::parse(&url)
                .and_then(|base| base.join(location))
                .map_err(|_| redirect("its Location isn't a valid URL"))?;

            if !matches!(next.scheme(), "http" | "https") {
                return Err(redirect("its Location isn't an HTTP or HTTPS URL"));
            }

            // As Guzzle does: 303, and 301 or 302 when not strict, turn unsafe methods into GET...
            if status.as_u16() <= 303 && !matches!(method, Method::GET | Method::HEAD | Method::OPTIONS) {
                method = Method::GET;
            }
            url = next.into();
        }

        Err(SafeHttpError::Redirect {
            url,
            reason: "too many redirects",
        })
    }

    /// A request to `url` that may only connect to the public addresses its host resolves to now.
    pub(crate) async fn pinned(&self, method: Method, url: &str) -> Result<PendingRequest, SafeHttpError> {
        let unsafe_url = || SafeHttpError::UnsafeUrl { url: url.to_owned() };
        let host = checked_host(url).ok_or_else(unsafe_url)?;
        let ips = self.network.resolve_to_public_ips(&host).await;

        if ips.is_empty() {
            return Err(unsafe_url());
        }

        // An IP literal needs no lookup. Port 0 keeps the URL's port.
        let domain = unwrap_ipv6_literal(&host).parse::<IpAddr>().is_err().then_some(host);
        let addresses: Vec<SocketAddr> = ips.into_iter().map(|ip| SocketAddr::new(ip, 0)).collect();
        let mut request = client::request(method, url).headers(self.headers.clone());
        let connect_timeout = self.connect_timeout;

        if let Some(timeout) = self.timeout {
            request = request.timeout(timeout);
        }

        Ok(request.configure_transport(move |transport| {
            let mut transport = transport
                .redirect(Policy::none())
                .no_proxy()
                .dns_resolver(Arc::new(NoLookups));

            if let Some(timeout) = connect_timeout {
                transport = transport.connect_timeout(timeout);
            }

            match &domain {
                Some(domain) => transport.resolve_to_addrs(domain, &addresses),
                None => transport,
            }
        }))
    }
}

/// What the redirect loop reads from a buffered or a streamed response.
trait Hop {
    fn status(&self) -> StatusCode;
    fn header(&self, name: &str) -> Option<&str>;
}

impl Hop for Response {
    fn status(&self) -> StatusCode {
        Response::status(self)
    }

    fn header(&self, name: &str) -> Option<&str> {
        Response::header(self, name)
    }
}

impl Hop for StreamedResponse {
    fn status(&self) -> StatusCode {
        StreamedResponse::status(self)
    }

    fn header(&self, name: &str) -> Option<&str> {
        StreamedResponse::header(self, name)
    }
}

/// The transport's resolver for every host that isn't pinned, so nothing can reach DNS behind
/// the check.
pub(crate) struct NoLookups;

impl Resolve for NoLookups {
    fn resolve(&self, name: Name) -> Resolving {
        let error = io::Error::other(format!(
            "{} wasn't checked, so SafeHttp won't resolve it",
            name.as_str()
        ));

        Box::pin(async move { Err(error.into()) })
    }
}
