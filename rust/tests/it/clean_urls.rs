//! The clean-URL fallback: a port of tests/Feature/CleanUrlsTest.php, plus the paths that must
//! still reach PHP before it.

use app::http::vite::Vite;
use laravel::testing::prelude::*;

const VITE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/vite");

fn app_with(clean_urls: &str, demo: &str) -> Application {
    let app = app::testing::configure()
        .with_envs([
            ("CLEAN_URLS_ENABLED", clean_urls),
            ("KOEL_DEMO", demo),
            // These pages must work without PHP. Proxy exclusions are checked in proxy.rs.
            ("KOEL_LEGACY_URL", "http://127.0.0.1:9"),
        ])
        .create();
    app.swap(Vite::in_public(VITE));
    app
}

fn clean_urls() -> Application {
    app_with("true", "false")
}

fn no_clean_urls() -> Application {
    app_with("false", "false")
}

fn demo_clean_urls() -> Application {
    app_with("true", "true")
}

fn is_the_app(html: &str) -> bool {
    html.contains("window.KOEL = ") && html.contains("app-H8.js")
}

#[laravel::test(app = clean_urls)]
async fn serves_the_app_for_a_screen_path_when_enabled(app: Application) {
    let response = app.get("/albums/123").await;

    response
        .assert_ok()
        .assert_header("content-type", "text/html; charset=utf-8");
    assert!(is_the_app(&response.text()));
    let head = app.request(laravel::http::Method::HEAD, "/albums/123").await;
    head.assert_ok()
        .assert_header("content-type", "text/html; charset=utf-8");
    assert!(head.text().is_empty());
}

#[laravel::test(app = no_clean_urls)]
async fn leaves_unknown_paths_alone_when_disabled(app: Application) {
    let page = app.get("/albums/123").await;
    page.assert_status(404);
    assert!(!is_the_app(&page.text()));

    app.get("/albums/123")
        .header("accept", "application/json")
        .await
        .assert_status(404)
        .assert_json(serde_json::json!({ "message": "" }));
}

#[laravel::test(app = clean_urls)]
async fn tells_the_app_whether_clean_urls_are_on(app: Application) {
    app.get("/").await.assert_ok().assert_see_html(r#""clean_urls":true"#);
}

/// Every screen path of the Vue router, as CleanUrlsTest's data provider builds them.
#[laravel::test(app = clean_urls)]
async fn leaves_every_screen_path_to_the_app(app: Application) {
    let routes = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../resources/assets/js/config/routes.ts"
    ))
    .unwrap();
    let paths: Vec<String> = regex::Regex::new(r"path: '([^']+)'")
        .unwrap()
        .captures_iter(&routes)
        .map(|captures| {
            let path = regex::Regex::new(r":\w+\??")
                .unwrap()
                .replace_all(&captures[1], "sample");
            format!("/{}", path.trim_start_matches('/'))
        })
        .collect();
    assert!(paths.len() > 30, "{paths:?}");

    for path in paths {
        let response = app.get(&path).await;
        assert_eq!(
            response.status(),
            200,
            "{path} isn't left to the app: {}",
            response.text()
        );
        assert!(is_the_app(&response.text()), "{path}");
    }
}

// PHP answers a Subsonic path it has no route for as a Subsonic error; with clean URLs, its
// fallback renders the app for it like any other path.
#[laravel::test(app = clean_urls)]
async fn renders_the_app_for_subsonic_paths_with_clean_urls(app: Application) {
    assert!(is_the_app(&app.get("/rest/a/b").await.text()));
}

#[laravel::test(app = demo_clean_urls)]
async fn demo_mode_falls_back_to_the_demo_index(app: Application) {
    // No demo account flashed yet: a new session first, as `GET /` does.
    let base = laravel::url::to("/");
    app.get("/albums/1")
        .await
        .assert_redirect_to(format!("{}/demo/new-session", base.trim_end_matches('/')));

    let session = app.get("/demo/new-session").header("user-agent", "Googlebot").await;
    let page = app.get("/albums/1").with_cookies_from(&session).await;
    page.assert_ok().assert_see_html("window.KOEL.demo_account");
    app.get("/albums/1")
        .with_cookies_from(&page)
        .await
        .assert_redirect_to(format!("{}/demo/new-session", base.trim_end_matches('/')));
}
