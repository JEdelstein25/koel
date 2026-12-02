//! The pages that boot the Vue app, their manifests and koel's error pages: ports of
//! tests/Feature/HomeTest.php, PwaManifestTest.php, KoelPlus/PwaManifestTest.php and the
//! index-page cases of KoelPlus/ProxyAuthTest.php (the service's own cases are in proxy_auth.rs).
//!
//! The pages read Vite's manifest from `tests/fixtures/vite`, as PHP's tests call `withoutVite()`,
//! and its tags must be the ones PHP's `Vite` renders for that manifest (recorded below).

use std::sync::Arc;

use app::enums::Edition;
use app::http::vite::Vite;
use app::models::{Organization, PersonalAccessToken, Setting, User};
use app::services::license::LicenseStatus;
use laravel::model::update;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/vite");

fn with_vite(app: &Application) {
    app.swap(Vite::in_public(FIXTURE));
}

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

fn reverb() -> Application {
    app::testing::configure()
        .with_envs([
            ("BROADCAST_CONNECTION", "reverb"),
            // Laravel Rust refuses a Reverb connection without an ID; CI has no rust/.env to give one.
            ("REVERB_APP_ID", "koel"),
            ("REVERB_APP_SECRET", "reverb-secret"),
            ("REVERB_APP_KEY", "reverb-key"),
            ("REVERB_HOST", "ws.example.com"),
            ("REVERB_PORT", "443"),
            ("REVERB_SCHEME", "https"),
        ])
        .create()
}

fn null_broadcaster() -> Application {
    app::testing::configure().with_env("BROADCAST_CONNECTION", "null").create()
}

fn cdn() -> Application {
    app::testing::configure().with_env("CDN_URL", "https://cdn.example.com").create()
}

fn proxy_auth(enabled: &'static str) -> Application {
    app::testing::configure()
        .with_envs([
            ("PROXY_AUTH_ENABLED", enabled),
            ("PROXY_AUTH_ALLOW_LIST", "192.168.1.0/24"),
            ("PROXY_AUTH_USER_HEADER", "remote-user"),
            ("PROXY_AUTH_PREFERRED_NAME_HEADER", "remote-preferred-name"),
        ])
        .create()
}

fn proxy_auth_on() -> Application {
    proxy_auth("true")
}

fn proxy_auth_off() -> Application {
    proxy_auth("false")
}

async fn page(app: &Application, path: &str) -> TestResponse {
    with_vite(app);
    let response = app.get(path).await;
    response.assert_ok().assert_header("content-type", "text/html; charset=utf-8");
    response
}

/// window.KOEL as the browser ends up with it: the base object, then index's `Object.assign` and
/// its key assignment.
fn koel_globals(html: &str) -> Value {
    let json_after = |marker: &str| -> Option<Value> {
        let start = html.find(marker)? + marker.len();
        serde_json::Deserializer::from_str(&html[start..])
            .into_iter::<Value>()
            .next()?
            .ok()
    };
    let mut globals = json_after("window.KOEL = ").expect("window.KOEL");
    if let Some(Value::Object(extra)) = json_after("Object.assign(window.KOEL, ") {
        globals.as_object_mut().unwrap().extend(extra);
    }
    for key in ["demo_account", "auth_token", "two_factor_login_token"] {
        if let Some(value) = json_after(&format!("window.KOEL.{key} = ")) {
            globals[key] = value;
        }
    }
    globals
}

fn manifest(response: &TestResponse) -> Value {
    response
        .assert_ok()
        .assert_header("content-type", "application/manifest+json");
    serde_json::from_str(&response.text()).expect("a JSON manifest")
}

/// What PHP's `Vite` renders for the fixture's entries, with `{root}` for the asset root.
const APP_TAGS: &str = r#"<link rel="preload" as="style" href="{root}/build/assets/shared-C3.css" /><link rel="preload" as="style" href="{root}/build/assets/helpers-E5.css" /><link rel="preload" as="style" href="{root}/build/assets/app-I9.css" /><link rel="modulepreload" as="script" href="{root}/build/assets/app-H8.js" /><link rel="modulepreload" as="script" href="{root}/build/assets/shared-A1.js" /><link rel="modulepreload" as="script" href="{root}/build/assets/runtime-B2.js" /><link rel="modulepreload" as="script" href="{root}/build/assets/helpers-D4.js" /><link rel="stylesheet" href="{root}/build/assets/shared-C3.css" /><link rel="stylesheet" href="{root}/build/assets/helpers-E5.css" /><link rel="stylesheet" href="{root}/build/assets/app-I9.css" /><script type="module" src="{root}/build/assets/app-H8.js"></script>"#;
const REMOTE_TAGS: &str = r#"<link rel="preload" as="style" href="{root}/build/assets/shared-C3.css" /><link rel="preload" as="style" href="{root}/build/assets/remote-K2.css" /><link rel="modulepreload" as="script" href="{root}/build/assets/remote-J1.js" /><link rel="modulepreload" as="script" href="{root}/build/assets/runtime-B2.js" /><link rel="modulepreload" as="script" href="{root}/build/assets/shared-A1.js" /><link rel="stylesheet" href="{root}/build/assets/shared-C3.css" /><link rel="stylesheet" href="{root}/build/assets/remote-K2.css" /><script type="module" src="{root}/build/assets/remote-J1.js"></script>"#;

fn root(globals: &Value) -> String {
    globals["base_url"].as_str().unwrap().trim_end_matches('/').to_owned()
}

#[laravel::test]
async fn renders(app: Application) -> laravel::Result<()> {
    let html = page(&app, "/").await.text();
    let globals = koel_globals(&html);

    let keys: Vec<&str> = globals.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "base_url", "build", "clean_urls", "is_demo", "pusher", "reverb", "branding", "gravatar",
            "mailer_configured", "sso_providers", "sso_oidc_label", "accepted_audio_extensions",
        ]
    );
    assert_eq!(globals["branding"], json!({ "name": "Koel", "logo": null, "cover": null }));
    assert_eq!(globals["sso_providers"], json!([]));
    assert_eq!(globals["sso_oidc_label"], "OpenID Connect");
    assert_eq!(globals["gravatar"], json!({ "url": "https://www.gravatar.com/avatar", "default": "robohash" }));
    assert!(globals["accepted_audio_extensions"].as_array().unwrap().contains(&json!("flac")));
    assert!(html.contains("<title>Koel</title>"));
    assert!(html.ends_with(&format!("{}</body>\n</html>\n", APP_TAGS.replace("{root}", &root(&globals)))));

    Ok(())
}

#[laravel::test(app = reverb)]
async fn renders_reverb_server_when_broadcasting_through_reverb(app: Application) -> laravel::Result<()> {
    page(&app, "/").await.assert_see_html(
        r#""reverb":{"app_key":"reverb-key","host":"ws.example.com","port":443,"tls":true}"#,
    );

    Ok(())
}

#[laravel::test(app = null_broadcaster)]
async fn renders_no_reverb_server_when_broadcasting_elsewhere(app: Application) -> laravel::Result<()> {
    page(&app, "/").await.assert_see_html(r#""reverb":null"#);

    Ok(())
}

#[laravel::test]
async fn renders_the_remote_controller(app: Application) -> laravel::Result<()> {
    let html = page(&app, "/remote").await.text();
    let globals = koel_globals(&html);

    assert!(html.contains("<title>Koel - Remote Controller</title>"));
    assert!(globals.get("mailer_configured").is_none());
    assert!(html.ends_with(&format!("{}</body>\n</html>\n", REMOTE_TAGS.replace("{root}", &root(&globals)))));

    Ok(())
}

#[laravel::test]
async fn points_at_the_dev_server_while_vite_runs(app: Application) -> laravel::Result<()> {
    let public = tempfile::tempdir()?;
    std::fs::write(public.path().join("hot"), "http://[::1]:5173 \n")?;
    app.swap(Vite::in_public(public.path()));

    app.get("/").await.assert_ok().assert_see_html(
        r#"<script type="module" src="http://[::1]:5173/@vite/client"></script><script type="module" src="http://[::1]:5173/resources/assets/js/app.ts"></script></body>"#,
    );

    Ok(())
}

#[laravel::test]
async fn fails_without_a_vite_manifest(app: Application) -> laravel::Result<()> {
    let public = tempfile::tempdir()?;
    app.swap(Vite::in_public(public.path()));

    app.get("/").await.assert_status(500);

    Ok(())
}

#[laravel::test]
async fn serves_app_manifest(app: Application) -> laravel::Result<()> {
    let manifest = manifest(&app.get("/manifest.json").header("host", "music.example.com").await);

    assert_eq!(
        manifest,
        json!({
            "name": "Koel",
            "start_url": "http://music.example.com/",
            "display": "standalone",
            "orientation": "portrait",
            "icons": [{ "src": "http://music.example.com/img/icon.png", "sizes": "192x192", "type": "image/png" }],
            "background_color": "#111111",
            "description": "Personal audio streaming service that works.",
            "theme_color": "#111111",
        })
    );

    Ok(())
}

#[laravel::test]
async fn serves_remote_manifest(app: Application) -> laravel::Result<()> {
    let manifest = manifest(&app.get("/manifest-remote.json").header("host", "music.example.com").await);

    assert_eq!(manifest["name"], "Koel Remote Controller");
    assert_eq!(manifest["start_url"], "http://music.example.com/remote");

    Ok(())
}

#[laravel::test(app = cdn)]
async fn icon_is_served_from_cdn_when_configured(app: Application) -> laravel::Result<()> {
    let manifest = manifest(&app.get("/manifest.json").await);

    assert_eq!(manifest["icons"][0]["src"], "https://cdn.example.com/img/icon.png");

    Ok(())
}

#[laravel::test]
async fn each_page_links_its_own_manifest(app: Application) -> laravel::Result<()> {
    let html = page(&app, "/").await.text();
    let root = root(&koel_globals(&html));
    assert!(html.contains(&format!(r#"rel="manifest" crossorigin="use-credentials" href="{root}/manifest.json""#)));

    page(&app, "/remote").await.assert_see_html(&format!(
        r#"rel="manifest" crossorigin="use-credentials" href="{root}/manifest-remote.json""#
    ));

    Ok(())
}

#[laravel::test]
async fn page_theme_color_matches_the_manifest(app: Application) -> laravel::Result<()> {
    let theme_color = manifest(&app.get("/manifest.json").await)["theme_color"].clone();

    page(&app, "/")
        .await
        .assert_see_html(&format!(r#"<meta name="theme-color" content="{}">"#, theme_color.as_str().unwrap()));

    Ok(())
}

#[laravel::test]
async fn manifests_use_branded_name(app: Application) -> laravel::Result<()> {
    plus(&app);
    Setting::set("branding", &json!({ "name": "Little Bird" }), Some(&Organization::default_organization().await?))
        .await?;

    assert_eq!(manifest(&app.get("/manifest.json").await)["name"], "Little Bird");
    assert_eq!(manifest(&app.get("/manifest-remote.json").await)["name"], "Little Bird Remote Controller");

    Ok(())
}

#[laravel::test]
async fn pages_escape_the_branding_as_blade_does(app: Application) -> laravel::Result<()> {
    plus(&app);
    let branding = json!({ "name": "Tom & Jerry's <Tunes>", "logo": "https://example.com/logo.png?a=1&b=2" });
    Setting::set("branding", &branding, Some(&Organization::default_organization().await?)).await?;

    let html = page(&app, "/remote").await.text();

    assert!(html.contains("<title>Tom &amp; Jerry&#039;s &lt;Tunes&gt; - Remote Controller</title>"));
    assert!(html.contains(r#"<link rel="icon" type="image/x-icon" href="https://example.com/logo.png?a=1&amp;b=2" />"#));
    assert!(html.contains(r#""name":"Tom \u0026 Jerry\u0027s \u003CTunes\u003E""#));
    assert_eq!(koel_globals(&html)["branding"]["name"], "Tom & Jerry's <Tunes>");

    Ok(())
}

// ------------------------------------------------------------------ reverse-proxy sign-in

async fn proxied(app: &Application, ip: [u8; 4], headers: &[(&str, &str)]) -> Value {
    with_vite(app);
    let mut request = app.get("/").with_ip(ip);
    for (name, value) in headers {
        request = request.header(name, *value);
    }
    let response = request.await;
    response.assert_ok();
    koel_globals(&response.text())
}

const BRUCE: &[(&str, &str)] = &[("remote-user", "123456"), ("remote-preferred-name", "Bruce Dickinson")];

async fn token_owner(globals: &Value) -> laravel::Result<i64> {
    let token = globals["auth_token"]["token"].as_str().expect("an auth token");
    assert!(globals["auth_token"]["audio-token"].is_string());
    let token = PersonalAccessToken::find_token(token).await?.expect("a stored token");
    Ok(token.tokenable_id)
}

#[laravel::test(app = proxy_auth_on)]
async fn proxy_authenticate_new_user(app: Application) -> laravel::Result<()> {
    plus(&app);

    let globals = proxied(&app, [192, 168, 1, 127], BRUCE).await;

    let user = User::first_where(User::email.eq("123456@reverse.proxy")).await?.expect("the new user");
    assert_eq!(user.name, "Bruce Dickinson");
    assert_eq!(token_owner(&globals).await?, user.id);

    Ok(())
}

#[laravel::test(app = proxy_auth_on)]
async fn proxy_authenticated_user_bypasses_two_factor_challenge(app: Application) -> laravel::Result<()> {
    plus(&app);
    let mut user = User::factory().create().await?;
    update!(user {
        sso_id: Some("123456".to_owned()),
        sso_provider: Some("Reverse Proxy".to_owned()),
        two_factor_confirmed_at: Some(app::models::now()),
    })
    .await?;

    let globals = proxied(&app, [192, 168, 1, 127], BRUCE).await;

    assert_eq!(token_owner(&globals).await?, user.id);
    assert!(globals.get("two_factor_login_token").is_none());

    Ok(())
}

#[laravel::test(app = proxy_auth_on)]
async fn proxy_authenticate_with_disallowed_ip(app: Application) -> laravel::Result<()> {
    plus(&app);

    let globals = proxied(&app, [255, 168, 1, 127], BRUCE).await;

    assert!(globals.get("auth_token").is_none());
    assert!(User::first_where(User::email.eq("123456@reverse.proxy")).await?.is_none());

    Ok(())
}

#[laravel::test(app = proxy_auth_on)]
async fn proxy_auth_is_plus_only(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Edition::Community) as Arc<dyn LicenseStatus>);

    let globals = proxied(&app, [192, 168, 1, 127], BRUCE).await;

    assert!(globals.get("auth_token").is_none());
    assert!(User::first_where(User::email.eq("123456@reverse.proxy")).await?.is_none());

    Ok(())
}

#[laravel::test(app = proxy_auth_off)]
async fn proxy_auth_stays_off_unless_enabled(app: Application) -> laravel::Result<()> {
    plus(&app);

    let globals = proxied(&app, [192, 168, 1, 127], BRUCE).await;

    assert!(globals.get("auth_token").is_none());

    Ok(())
}

#[laravel::test(app = proxy_auth_on)]
async fn proxied_user_pending_deletion_is_sent_away(app: Application) -> laravel::Result<()> {
    plus(&app);
    with_vite(&app);
    let mut user = User::factory().create().await?;
    update!(user {
        sso_id: Some("123456".to_owned()),
        sso_provider: Some("Reverse Proxy".to_owned()),
        deletion_requested_at: Some(app::models::now()),
    })
    .await?;

    // PHP's `logUserIn` throws `AuthenticationException`, which sends a browser to `/`.
    let mut request = app.get("/").with_ip([192, 168, 1, 127]);
    for (name, value) in BRUCE {
        request = request.header(name, *value);
    }
    request.await.assert_redirect_contains("/");

    Ok(())
}

// ------------------------------------------------------------------ error pages

#[laravel::test]
async fn error_pages_render_as_php_renders_them(_app: Application) -> laravel::Result<()> {
    let page = app::http::errors::not_found_page("No query results for model [App\\Models\\Song] <a&b's>");
    let body = axum::body::to_bytes(page.into_http().into_body(), usize::MAX).await?;
    assert_eq!(
        String::from_utf8(body.to_vec())?,
        include_str!("../fixtures/error_pages/404.html")
    );

    let page = laravel::view::view("errors.503", ()).render()?.into_string();
    assert_eq!(page, include_str!("../fixtures/error_pages/503.html"));

    Ok(())
}
