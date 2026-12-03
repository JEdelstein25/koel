//! The middleware every route shares, set up the way koel's bootstrap/app.php sets up the PHP
//! app's.

use std::net::IpAddr;

use laravel::config::Config;
use laravel::http::middleware::{HandleCors, SecurityHeaders, Throttle, TrustHosts};
use laravel::http::{Middleware, MiddlewareConfig, Next, Request, RequestId, Response, header, middleware};

use super::{auth, errors};
use crate::config::koel::Koel;
use crate::models::writes::AuditedRequest;

/// Symfony's `IpUtils::PRIVATE_RANGES`, which `TRUSTED_PROXIES=PRIVATE_SUBNETS` (the default)
/// stands for in the PHP app.
const PRIVATE_RANGES: [&str; 9] = [
    "127.0.0.0/8",
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "169.254.0.0/16",
    "100.64.0.0/10",
    "::1/128",
    "fc00::/7",
    "fe80::/10",
];

pub fn configure(middleware: &mut MiddlewareConfig, config: &Config) {
    let koel = config.section::<Koel>();

    middleware.trust_proxies(trusted_proxies(&koel.trusted_proxies));

    // koel answers any host until TRUSTED_HOSTS lists some. Laravel Rust would otherwise answer
    // only APP_URL's host in production...
    let hosts: Vec<&str> = koel
        .trusted_hosts
        .iter()
        .map(|host| host.trim())
        .filter(|host| !host.is_empty())
        .collect();
    middleware.replace(if hosts.is_empty() {
        TrustHosts::only(["*"])
    } else {
        TrustHosts::only(hosts)
    });

    // The PHP app sends neither header, and `X-Frame-Options` would stop other sites from framing
    // koel's embeds...
    middleware.remove::<SecurityHeaders>();
    middleware.prepend(php_responses);

    // Requests Rust doesn't route go to PHP as they came (`super::proxy`), and PHP answers their
    // CORS preflights and spoofs their methods itself. So CORS runs only on Rust's own API routes,
    // and the proxy forwards the method the client sent...
    middleware.remove::<HandleCors>();
    middleware.prepend(super::proxy::remember_method);

    middleware.api(|api| {
        api.prepend(HandleCors::default())
            .prepend(add_request_context)
            .append(add_build_header);
    });
    middleware.web(|web| {
        web.prepend(add_request_context);
    });
}

/// The limit PHP's routes name `throttle:10,1`: login, password resets, invitations, the demo's
/// new session, and the AI prompt share one counter per client.
#[must_use]
pub fn strict_throttle() -> ClientThrottle {
    ClientThrottle(Throttle::per_minute(10))
}

/// The limit PHP's embed routes name `throttle:60,1,embeds`, counted apart from other routes.
#[must_use]
pub fn embeds_throttle() -> ClientThrottle {
    ClientThrottle(Throttle::per_minute(60).bucket("embeds"))
}

/// A throttle that counts each client as `ThrottleRequests::resolveRequestSignature()` does: the
/// bearer token's user (`$request->user()`, Sanctum's guard, whatever the token's abilities), else
/// the address as PHP spells it ([`php_client_ip`](super::client_ip::php_client_ip)), not
/// Laravel Rust's parsed one.
#[derive(Clone)]
pub struct ClientThrottle(Throttle);

impl Middleware for ClientThrottle {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let client = match auth::token_user(&request, false).await? {
            Some(found) => format!("user:{}", found.user.id),
            None => format!("ip:{}", super::client_ip::php_client_ip(&request)),
        };

        self.0.clone().by(client).handle(request, next).await
    }
}

/// PHP's `embeds.enabled` (`EnsureEmbedsEnabled`): with `EMBED_ENABLED` off, the embed routes
/// answer 404, koel's 404 page for a browser.
#[middleware]
pub async fn embeds_enabled(request: Request, next: Next) -> laravel::Result<Response> {
    if !laravel::config().section::<Koel>().embed_enabled {
        if !errors::expects_json(&request) {
            return Ok(errors::not_found_page(""));
        }
        return Err(laravel::abort(404));
    }

    Ok(next.run(request).await)
}

/// The proxies `TRUSTED_PROXIES` names, as the PHP app reads it: a comma-separated list of
/// addresses and networks, `*` or `**` for every proxy, and `PRIVATE_SUBNETS` for private networks.
/// Entries that aren't addresses or networks trust nothing, as in PHP.
pub(crate) fn trusted_proxies(setting: &str) -> Vec<String> {
    let mut proxies = Vec::new();

    for entry in setting.split(',').map(str::trim).filter(|entry| !entry.is_empty()) {
        match entry {
            "*" | "**" => return vec!["*".to_owned()],
            "PRIVATE_SUBNETS" | "private_ranges" => proxies.extend(PRIVATE_RANGES.map(str::to_owned)),
            _ if is_address_or_network(entry) => proxies.push(entry.to_owned()),
            _ => tracing::warn!(
                proxy = entry,
                "TRUSTED_PROXIES lists a proxy that isn't an IP address or network"
            ),
        }
    }

    proxies
}

fn is_address_or_network(entry: &str) -> bool {
    let (address, prefix) = entry
        .split_once('/')
        .map_or((entry, None), |(address, prefix)| (address, Some(prefix)));
    let Ok(address) = address.parse::<IpAddr>() else {
        return false;
    };
    let longest = if address.is_ipv4() { 32 } else { 128 };

    prefix.is_none_or(|prefix| prefix.parse::<u8>().is_ok_and(|prefix| prefix <= longest))
}

/// Gives every response the headers and error bodies the PHP app sends. It runs first, so it sees
/// the errors the other global middleware raise, such as an untrusted host's `400`.
#[middleware]
pub async fn php_responses(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    if let Some(super::proxy::Proxied(headers)) = response.extensions().get::<super::proxy::Proxied>().cloned() {
        *response.headers_mut() = headers;
        return response;
    }

    let mut response = errors::php_error_body(response).await;
    redirect_page(&mut response);
    cache_control(&mut response);
    empty_body(&mut response);

    response
}

/// Symfony's `Response::prepare` sends a `204` or `304` without a body or its headers, such as the
/// `204` an `abort(204, ..)` renders (`#[DisabledInDemo(204)]`).
fn empty_body(response: &mut Response) {
    if matches!(response.status().as_u16(), 204 | 304) {
        *response.body_mut() = axum::body::Body::empty();
        response.headers_mut().remove(header::CONTENT_TYPE);
        response.headers_mut().remove(header::CONTENT_LENGTH);
    }
}

/// The page Symfony's `RedirectResponse` sends with every PHP redirect, for a redirect without a
/// body of its own.
fn redirect_page(response: &mut Response) {
    use axum::body::HttpBody as _;

    // The redirect's URL, non-ASCII (UTF-8) bytes included.
    let Some(location) = response
        .headers()
        .get(header::LOCATION)
        .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
    else {
        return;
    };
    if !response.status().is_redirection()
        || response.headers().contains_key(header::CONTENT_TYPE)
        || response.body().size_hint().exact() != Some(0)
    {
        return;
    }

    let url = location
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('\'', "&#039;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let page = format!(
        "<!DOCTYPE html>
<html>
    <head>
        <meta charset=\"UTF-8\" />
        <meta http-equiv=\"refresh\" content=\"0;url='{url}'\" />

        <title>Redirecting to {url}</title>
    </head>
    <body>
        Redirecting to <a href=\"{url}\">{url}</a>.
    </body>
</html>"
    );

    response.headers_mut().remove(header::CONTENT_LENGTH);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("text/html; charset=utf-8"),
    );
    *response.body_mut() = page.into();
}

/// Tags everything the request logs, including the jobs it dispatches, with its request ID and its
/// user's ID, as PHP's `AddRequestContextForLogging` does. Like PHP, it resolves the bearer token's
/// user here, before any route's auth middleware, so routes without auth log the user too; `user_id`
/// stays `null` for guests. The guards reuse what it found. A token in the query is read only by
/// the routes that take one, whose guard adds `user_id` then.
#[middleware]
pub async fn add_request_context(mut request: Request, next: Next) -> laravel::Result<Response> {
    if let Some(id) = request.extension::<RequestId>() {
        laravel::context::add("request_id", id.as_str());
    }
    laravel::context::add("user_id", serde_json::Value::Null);

    if auth::bearer_token(&request).is_some() {
        let found = auth::token_user(&request, false).await?;
        request.extensions_mut().insert(auth::BearerUser(found));
    }

    // The request's model writes are audited with its URL, address and user agent...
    let audited = AuditedRequest::of(&request);
    Ok(audited.scope(next.run(request)).await)
}

/// Sends the frontend's build ID as `X-Koel-Build`, so open tabs notice a new release.
#[middleware]
pub async fn add_build_header(request: Request, next: Next) -> Response {
    let response = next.run(request).await;

    // PHP checks the user and the rate limit outside this middleware, so their errors go without it,
    // and a response PHP sent (`proxy::php_unless_song_uuid`) already has PHP's headers...
    if response.extensions().get::<errors::SkipBuildHeader>().is_some()
        || response.extensions().get::<super::proxy::Proxied>().is_some()
    {
        return response;
    }

    match crate::services::build_identifier::koel_build_id().await {
        Some(build) => response.with_header("x-koel-build", build),
        None => response,
    }
}

/// PHP's `#[RequiresPlus($code)]` (`RestrictPlusFeatures`): on Community, the route answers `code`
/// (PHP's default is 404) instead of running.
///
/// Attach it after the route's auth middleware, where PHP's middleware priority puts it, so a guest
/// still gets the 401 first:
///
/// ```ignore
/// route.middleware(Authenticate::via::<ApiToken>()).group(|route| {
///     route.put("/songs/publicize", songs::publicize).middleware(requires_plus(404));
/// });
/// ```
#[middleware]
pub async fn requires_plus(request: Request, next: Next, code: u16) -> laravel::Result<Response> {
    if let Some(refused) = refuse_unless_plus(&request, code).await? {
        return Ok(refused);
    }

    Ok(next.run(request).await)
}

/// [`requires_plus`]'s check, for a handler whose route binds a model: PHP's `SubstituteBindings`
/// runs before `RestrictPlusFeatures`, so an unknown model answers its 404 first. Call it after the
/// binding; `Some` is the page to answer with.
pub async fn refuse_unless_plus(request: &Request, code: u16) -> laravel::Result<Option<Response>> {
    if crate::services::license::is_community().await? {
        return errors::abort(request, code).map(Some);
    }

    Ok(None)
}

/// PHP's `#[DisabledInDemo($code, $allowAdminOverride)]` (`HandleDemoMode`): in demo mode
/// (`KOEL_DEMO`), the route answers `code` (PHP's default is 403) with "This action is disabled in
/// demo mode.", unless `admin_override` is on (PHP's default) and the user is an admin. Attach it
/// like [`requires_plus`], such as `.middleware(disabled_in_demo(403, true))`.
#[middleware]
pub async fn disabled_in_demo(
    request: Request,
    next: Next,
    code: u16,
    admin_override: bool,
) -> laravel::Result<Response> {
    if laravel::config().section::<Koel>().demo {
        demo_constraint(&request, code, admin_override).await?;
    }

    Ok(next.run(request).await)
}

/// [`disabled_in_demo`]'s check, for a handler whose route binds a model: PHP's `SubstituteBindings`
/// runs before `HandleDemoMode`, so an unknown model answers its 404 first. Call it after the
/// binding.
pub async fn refuse_in_demo(request: &Request, code: u16, admin_override: bool) -> laravel::Result<()> {
    if laravel::config().section::<Koel>().demo {
        demo_constraint(request, code, admin_override).await?;
    }

    Ok(())
}

/// PHP's `#[RequiresDemo($code, $allowAdminOverride)]`: the reverse of [`disabled_in_demo`], for
/// routes that exist only in demo mode.
#[middleware]
pub async fn requires_demo(request: Request, next: Next, code: u16, admin_override: bool) -> laravel::Result<Response> {
    if !laravel::config().section::<Koel>().demo {
        demo_constraint(&request, code, admin_override).await?;
    }

    Ok(next.run(request).await)
}

/// `HandleDemoMode`'s callback: an admin passes when the route allows it; everyone else gets `code`.
async fn demo_constraint(request: &Request, code: u16, admin_override: bool) -> laravel::Result<()> {
    if admin_override {
        // PHP's `auth()->user()`: the default `api` guard, Sanctum's, takes the bearer token on any
        // route and whatever its abilities.
        let user = auth::token_user(request, false).await?.map(|found| found.user);
        if let Some(user) = user
            && user.has_role(crate::models::Role::Admin).await?
        {
            return Ok(());
        }
    }

    Err(laravel::abort_with(code, "This action is disabled in demo mode."))
}

/// `Cache-Control` as Symfony computes it for every PHP response: `no-cache, private` when the
/// response sets no caching headers, and `private` unless it says otherwise.
fn cache_control(response: &mut Response) {
    let headers = response.headers_mut();
    let value = match headers.get(header::CACHE_CONTROL).and_then(|value| value.to_str().ok()) {
        None if headers.contains_key(header::LAST_MODIFIED) || headers.contains_key(header::EXPIRES) => {
            "private, must-revalidate".to_owned()
        }
        None => "no-cache, private".to_owned(),
        Some(value) => {
            let directives: Vec<String> = value
                .split(',')
                .map(|directive| directive.trim().to_ascii_lowercase())
                .collect();
            let says = |name: &str| {
                directives
                    .iter()
                    .any(|directive| directive.split('=').next() == Some(name))
            };

            if says("public") || says("private") || says("s-maxage") {
                return;
            }
            format!("{value}, private")
        }
    };

    if let Ok(value) = value.parse() {
        headers.insert(header::CACHE_CONTROL, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trusted_proxies_read_like_php() {
        assert_eq!(trusted_proxies("PRIVATE_SUBNETS"), PRIVATE_RANGES);
        assert_eq!(trusted_proxies("10.0.0.1, **"), ["*"]);
        assert_eq!(
            trusted_proxies(" 10.0.0.1 ,2001:db8::/32,proxy.internal,10.0.0.0/33,"),
            ["10.0.0.1", "2001:db8::/32"]
        );
        assert!(trusted_proxies("").is_empty());
    }
}
