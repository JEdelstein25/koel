//! The shared HTTP layer, checked against what the PHP app answers on the same requests.

use laravel::auth::{Authenticatable, Authenticate, RequestGuard};
use laravel::hash::PasswordHash;
use laravel::testing::prelude::*;
use laravel::validation::Valid;
use serde_json::Value;

use app::http::middleware::strict_throttle;

#[derive(Clone)]
struct Nobody;

impl Authenticatable for Nobody {
    type Id = u64;

    fn auth_id(&self) -> u64 {
        0
    }

    fn auth_password(&self) -> Option<&PasswordHash> {
        None
    }

    fn remember_token(&self) -> Option<&str> {
        None
    }
}

/// A guard that never finds a user, like koel's token guard on a request without a token.
struct NoTokens;

impl RequestGuard for NoTokens {
    type User = Nobody;

    async fn user(&self, _request: &Request) -> laravel::Result<Option<Nobody>> {
        Ok(None)
    }
}

#[laravel::input]
#[validate(anyone)]
struct Login {
    #[validate(required, email)]
    email: String,
    #[validate(required)]
    password: String,
}

fn test_routes(route: &mut Router) {
    route.prefix("/test").group(|route| {
        route
            .get("/me", async || StatusCode::OK)
            .middleware(Authenticate::via::<NoTokens>());
        route.post("/login", async |_: Valid<Login>| StatusCode::NO_CONTENT);
        route.post("/echo", async |request: Request| -> laravel::Result<Json<Value>> {
            Ok(Json(request.json::<Value>()?))
        });
        route.get("/client", async |request: Request| {
            Json(json!({ "ip": request.ip().to_string(), "origin": request.origin() }))
        });
        route.get("/context", async || {
            Json(json!({ "request_id": laravel::context::get::<String>("request_id") }))
        });
        route.get("/url", async || app::http::url("/play"));
        route.get("/missing", async || -> laravel::Result<()> { Err(laravel::abort(404)) });
        route.get("/forbidden", async || -> laravel::Result<()> {
            Err(laravel::abort(403))
        });
        route.get("/invalid-credentials", async || -> laravel::Result<()> {
            Err(laravel::abort_with(401, "Invalid credentials"))
        });
        route.get("/song", async || -> laravel::Result<()> {
            Err(laravel::abort_with(404, "Chanson introuvable"))
        });
        route.get("/broken", async || -> laravel::Result<()> {
            Err(laravel::Error::msg("the disk is gone"))
        });
        route
            .get("/throttled", async || StatusCode::OK)
            .middleware(strict_throttle());
    });
}

fn configure() -> laravel::foundation::ApplicationBuilder {
    with_test_routes(app::testing::configure().with_env("APP_URL", "http://localhost"))
}

fn with_test_routes(app: laravel::foundation::ApplicationBuilder) -> laravel::foundation::ApplicationBuilder {
    app.with_services(|app| {
        app.instance(NoTokens);
    })
    .with_routing(|routing, _| {
        routing.api(test_routes);
    })
}

fn testing() -> Application {
    configure().create()
}

/// Production refuses to refresh a database, and these tests don't use one.
fn production(trusted_hosts: &str) -> Application {
    with_test_routes(app::configure().for_testing(env!("CARGO_MANIFEST_DIR")).with_envs([
        ("APP_ENV", "production"),
        ("APP_DEBUG", "false"),
        ("APP_URL", "http://localhost"),
        ("TRUSTED_HOSTS", trusted_hosts),
    ]))
    .create()
}

fn production_with_any_host() -> Application {
    production("")
}

fn production_with_trusted_hosts() -> Application {
    production(" music.example.com , *.example.org,")
}

fn trusting_every_proxy() -> Application {
    configure().with_env("TRUSTED_PROXIES", "*").create()
}

fn forcing_https() -> Application {
    configure().with_env("FORCE_HTTPS", "true").create()
}

fn with_a_frontend_build() -> Application {
    let root = tempfile::tempdir().unwrap().keep();
    std::fs::create_dir_all(root.join("rust")).unwrap();
    std::fs::create_dir_all(root.join("public/build")).unwrap();
    std::fs::write(root.join("public/build/build-id"), "61b52f5f215511f5\n").unwrap();

    with_test_routes(
        app::configure()
            .for_testing(root.join("rust"))
            .with_env("APP_ENV", "testing"),
    )
    .create()
}

#[laravel::test(app = production_with_any_host)]
async fn any_host_is_answered_until_trusted_hosts_lists_some(app: Application) {
    app.get("/api/test/client")
        .header("host", "anything.example")
        .await
        .assert_ok();
}

#[laravel::test(app = production_with_trusted_hosts)]
async fn only_trusted_hosts_and_their_wildcard_subdomains_are_answered(app: Application) {
    app.get("/api/test/client")
        .header("host", "music.example.com")
        .await
        .assert_ok();
    app.get("/api/test/client")
        .header("host", "a.b.example.org")
        .await
        .assert_ok();

    for host in [
        "evil.example",
        "music.example.com.evil.example",
        "example.org",
        "evil-example.org",
    ] {
        let response = app
            .get("/api/test/client")
            .header("host", host)
            .header("accept", "application/json")
            .await;
        response.assert_status(400);
        assert_eq!(
            response.text(),
            "{\n    \"message\": \"Bad request.\"\n}",
            "host {host}"
        );
    }
}

#[laravel::test(app = testing)]
async fn forwarded_headers_count_only_from_private_networks_by_default(app: Application) {
    let forwarded = |ip: [u8; 4]| {
        app.get("/api/test/client")
            .with_ip(ip)
            .header("x-forwarded-for", "203.0.113.9")
            .header("x-forwarded-proto", "https")
            .header("x-forwarded-host", "music.example.com")
    };

    forwarded([10, 1, 2, 3])
        .await
        .assert_json(json!({ "ip": "203.0.113.9", "origin": "https://music.example.com" }));
    forwarded([198, 51, 100, 7])
        .await
        .assert_json(json!({ "ip": "198.51.100.7", "origin": "http://localhost" }));
}

#[laravel::test(app = trusting_every_proxy)]
async fn every_proxy_is_trusted_with_an_asterisk(app: Application) {
    app.get("/api/test/client")
        .with_ip([198, 51, 100, 7])
        .header("x-forwarded-for", "203.0.113.9")
        .await
        .assert_json(json!({ "ip": "203.0.113.9" }));
}

#[laravel::test(app = testing)]
async fn strings_are_trimmed_except_passwords(app: Application) {
    app.post("/api/test/echo")
        .json(json!({
            "name": "  Queen  ",
            "password": " secret ",
            "password_confirmation": " secret ",
            "current_password": " old ",
            "blank": "   ",
            "tags": [" rock "],
        }))
        .await
        .assert_exact_json(json!({
            "name": "Queen",
            "password": " secret ",
            "password_confirmation": " secret ",
            "current_password": " old ",
            "blank": null,
            "tags": ["rock"],
        }));
}

#[laravel::test(app = with_a_frontend_build)]
async fn api_responses_carry_the_frontend_build_id(app: Application) {
    app.get("/api/test/client")
        .await
        .assert_header("x-koel-build", "61b52f5f215511f5");
    app.get("/api/test/missing")
        .await
        .assert_header("x-koel-build", "61b52f5f215511f5");

    // PHP checks the user before AddBuildHeader runs...
    app.get("/api/test/me")
        .header("accept", "application/json")
        .await
        .assert_header_missing("x-koel-build");
}

#[laravel::test(app = testing)]
async fn the_request_id_is_in_the_context(app: Application) {
    let response = app.get("/api/test/context").await;
    let id = response.header("x-request-id").unwrap().to_owned();

    response.assert_json(json!({ "request_id": id }));
}

#[laravel::test(app = forcing_https)]
async fn force_https_makes_urls_https(app: Application) {
    app.get("/api/test/url").await.assert_see("https://localhost/play");
}

#[laravel::test(app = testing)]
async fn urls_keep_the_request_scheme_without_force_https(app: Application) {
    app.get("/api/test/url").await.assert_see("http://localhost/play");
}

#[laravel::test(app = testing)]
async fn the_strict_limit_allows_ten_requests_a_minute(app: Application) {
    for remaining in (0..10).rev() {
        app.get("/api/test/throttled")
            .await
            .assert_ok()
            .assert_header("x-ratelimit-limit", "10")
            .assert_header("x-ratelimit-remaining", &remaining.to_string());
    }

    let response = app
        .get("/api/test/throttled")
        .header("accept", "application/json")
        .await;
    response
        .assert_too_many_requests()
        .assert_header_present("retry-after")
        .assert_header("x-ratelimit-remaining", "0")
        .assert_header_missing("x-koel-build");
    assert_eq!(response.text(), "{\n    \"message\": \"Too Many Attempts.\"\n}");
}

#[laravel::test(app = testing)]
async fn unauthenticated_json_requests_get_phps_401(app: Application) {
    for (name, value) in [("accept", "application/json"), ("x-requested-with", "XMLHttpRequest")] {
        let response = app.get("/api/test/me").header(name, value).await;

        response
            .assert_unauthorized()
            .assert_header("content-type", "application/json")
            .assert_header("cache-control", "no-cache, private");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
}

#[laravel::test(app = testing)]
async fn unauthenticated_browser_requests_go_home(app: Application) {
    app.get("/api/test/me")
        .header("accept", "text/html")
        .await
        .assert_redirect_to("http://localhost")
        .assert_header("content-type", "text/html; charset=utf-8")
        .assert_see_html(r#"<meta http-equiv="refresh" content="0;url='http://localhost'" />"#)
        .assert_see_html(r#"Redirecting to <a href="http://localhost">http://localhost</a>."#);
}

#[laravel::test(app = production_with_any_host)]
async fn errors_render_like_php(app: Application) {
    for (path, status, body) in [
        ("/api/test/missing", 404, "{\n    \"message\": \"\"\n}"),
        ("/api/test/forbidden", 403, "{\n    \"message\": \"\"\n}"),
        (
            "/api/test/invalid-credentials",
            401,
            "{\n    \"message\": \"Invalid credentials\"\n}",
        ),
        ("/api/test/song", 404, "{\n    \"message\": \"Chanson introuvable\"\n}"),
        ("/api/test/broken", 500, "{\n    \"message\": \"Server Error\"\n}"),
    ] {
        let response = app.get(path).header("accept", "application/json").await;

        response
            .assert_status(status)
            .assert_header("content-type", "application/json")
            .assert_header("cache-control", "no-cache, private");
        assert_eq!(response.text(), body, "{path}");
    }
}

#[laravel::test(app = testing)]
async fn validation_errors_render_like_php(app: Application) {
    let response = app.post("/api/test/login").json(json!({ "email": "nope" })).await;

    response
        .assert_unprocessable()
        .assert_header("cache-control", "no-cache, private");
    assert_eq!(
        response.text(),
        r#"{"message":"The email must be a valid email address. (and 1 more error)","errors":{"email":["The email must be a valid email address."],"password":["The password field is required."]}}"#
    );
}
