//! Demo mode's own routes: a port of tests/Feature/Demo/DemoSessionTest.php, plus the email each
//! client gets, its reuse, the routes outside demo mode and `api/demo/credits`.

use app::http::vite::Vite;
use app::models::{Role, User};
use laravel::db::col;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};

const VITE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/vite");
const BROWSER: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36";
const CRAWLER: &str = "Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)";

fn demo() -> Application {
    app::testing::configure().with_env("KOEL_DEMO", "true").create()
}

/// index.blade.php's `window.KOEL.demo_account`, if the page has one.
fn demo_account(html: &str) -> Option<Value> {
    let start = html.find("window.KOEL.demo_account = ")? + "window.KOEL.demo_account = ".len();
    serde_json::Deserializer::from_str(&html[start..])
        .into_iter::<Value>()
        .next()?
        .ok()
}

/// What PHP computes: `Str::take(sha1(config('app.key') . $ip), 8) . '@demo.koel.dev'`.
fn expected_email(ip: &str) -> String {
    let key = laravel::config().app.key.clone().unwrap();
    let hex: String = Sha1::digest(format!("{key}{ip}")).iter().map(|b| format!("{b:02x}")).collect();
    format!("{}@demo.koel.dev", &hex[..8])
}

async fn visit_home(app: &Application, user_agent: &str, ip: [u8; 4]) -> Value {
    app.swap(Vite::in_public(VITE));
    let response = app
        .get("/")
        .header("user-agent", user_agent)
        .with_ip(ip)
        .follow_redirects()
        .await;
    response.assert_ok().assert_see_html("window.KOEL.demo_account");

    demo_account(&response.text()).expect("a demo account")
}

#[laravel::test(app = demo)]
async fn dynamically_creates_demo_account(app: Application) -> laravel::Result<()> {
    let account = visit_home(&app, BROWSER, [203, 0, 113, 7]).await;

    assert_eq!(account, json!({ "email": expected_email("203.0.113.7"), "password": "demo" }));

    Ok(())
}

#[laravel::test(app = demo)]
async fn uses_fixed_demo_account_for_bots(app: Application) -> laravel::Result<()> {
    let account = visit_home(&app, CRAWLER, [203, 0, 113, 7]).await;

    assert_eq!(account, json!({ "email": "demo@koel.dev", "password": "demo" }));

    Ok(())
}

#[laravel::test(app = demo)]
async fn demo_account_is_provisioned_as_user_not_admin(app: Application) -> laravel::Result<()> {
    visit_home(&app, BROWSER, [203, 0, 113, 7]).await;

    let user = User::query()
        .filter(col("email").eq(expected_email("203.0.113.7")))
        .first_or_fail()
        .await?;
    assert_eq!(user.name, "Koel");
    assert!(user.has_role(Role::User).await?);
    assert!(!user.has_role(Role::Admin).await?);

    Ok(())
}

#[laravel::test(app = demo)]
async fn the_same_client_reuses_its_demo_user(app: Application) -> laravel::Result<()> {
    let first = visit_home(&app, BROWSER, [203, 0, 113, 7]).await;
    let again = visit_home(&app, BROWSER, [203, 0, 113, 7]).await;
    let other = visit_home(&app, BROWSER, [198, 51, 100, 9]).await;

    assert_eq!(first, again);
    assert_eq!(other["email"], expected_email("198.51.100.9"));
    assert_ne!(first["email"], other["email"]);
    let users = User::query()
        .filter(col("email").like("%@demo.koel.dev"))
        .count()
        .await?;
    assert_eq!(users, 2);

    Ok(())
}

#[laravel::test(app = demo)]
async fn redirects_through_a_new_session(app: Application) -> laravel::Result<()> {
    let base = laravel::url::to("/");
    app.get("/")
        .await
        .assert_redirect_to(format!("{}/demo/new-session", base.trim_end_matches('/')));

    let session = app.get("/demo/new-session").header("user-agent", CRAWLER).await;
    session
        .assert_redirect_to(base.trim_end_matches('/'))
        .assert_session_has("demo_account", json!({ "email": "demo@koel.dev", "password": "demo" }));

    // The account is flashed: the page after the redirect shows it, and the next one starts over.
    app.swap(Vite::in_public(VITE));
    let page = app.get("/").with_cookies_from(&session).await;
    page.assert_ok().assert_see_html("window.KOEL.demo_account");
    app.get("/")
        .with_cookies_from(&page)
        .await
        .assert_redirect_to(format!("{}/demo/new-session", base.trim_end_matches('/')));

    Ok(())
}

#[laravel::test]
async fn demo_routes_are_off_outside_demo_mode(app: Application) -> laravel::Result<()> {
    app.get("/demo/new-session").header("user-agent", BROWSER).await.assert_status(403);
    assert_eq!(User::query().filter(col("email").like("%demo.koel.dev")).count().await?, 0);

    // `/` is the regular app.
    app.swap(Vite::in_public(VITE));
    let page = app.get("/").await;
    page.assert_ok();
    assert!(demo_account(&page.text()).is_none());

    Ok(())
}

#[laravel::test]
async fn serves_empty_credits_without_the_file(app: Application) -> laravel::Result<()> {
    let response = app.get("/api/demo/credits").await;
    response.assert_ok();
    assert_eq!(response.text(), "[]");

    Ok(())
}

#[test]
fn detects_crawlers_like_php() {
    // Expectations from PHP's `(new CrawlerDetect)->isCrawler($agent)`; the package's own corpus of
    // 169,358 crawler and device agents gave the same answers on both sides.
    for (agent, expected) in [
        ("Googlebot/2.1 (+http://www.google.com/bot.html)", true),
        ("Mozilla/5.0 (compatible; bingbot/2.0; +http://www.bing.com/bingbot.htm)", true),
        ("curl/8.5.0", true),
        ("Mozilla/5.0 (compatible; YandexBot/3.0; +http://yandex.com/bots)", true),
        (BROWSER, false),
        ("Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15", false),
        ("Mozilla/5.0 (Linux; Android 13; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Mobile Safari/537.36", false),
        // The lookahead the Rust patterns spell out.
        ("Mozilla/5.0 (Linux; Android 10) YandexSearch/7.16", false),
        ("Mozilla/5.0 (Linux; Android 10) Yandex/7.16", true),
        ("", false),
        ("   ", false),
    ] {
        assert_eq!(app::services::crawler_detect::is_crawler(agent.as_bytes()), expected, "{agent}");
    }
}

/// The demo email of a request from `peer` forwarding `forwarded_for`.
async fn forwarded_email(app: &Application, peer: [u8; 4], forwarded_for: &str) -> String {
    let response = app
        .get("/demo/new-session")
        .header("user-agent", BROWSER)
        .header("x-forwarded-for", forwarded_for)
        .with_ip(peer)
        .await;
    response.assert_redirect();
    response.session("demo_account").expect("a demo account")["email"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[laravel::test(app = demo)]
async fn hashes_the_forwarded_address_as_php_spells_it(app: Application) -> laravel::Result<()> {
    // Symfony's `getClientIp()` keeps the entry's text, so each spelling is its own client.
    for (forwarded_for, client) in [
        ("2001:DB8::1", "2001:DB8::1"),
        ("2001:db8::1", "2001:db8::1"),
        ("2001:0DB8:0000:0000:0000:0000:0000:0001", "2001:0DB8:0000:0000:0000:0000:0000:0001"),
        ("2001:db8:0:0:0:0:0:1", "2001:db8:0:0:0:0:0:1"),
        ("::FFFF:203.0.113.7", "::FFFF:203.0.113.7"),
        ("[2001:DB8::1]:443", "2001:DB8::1"),
        (" 203.0.113.7:8080 ", "203.0.113.7"),
        // The right-most address that isn't a trusted (private) proxy, skipping invalid entries.
        ("2001:DB8::1, 198.51.100.9, 10.0.0.5", "198.51.100.9"),
        ("2001:DB8::1, garbage, fe80::1%eth0, 01.2.3.4", "2001:DB8::1"),
        ("2001:DB8::1, ::ffff:10.0.0.5", "2001:DB8::1"),
        // Only trusted proxies: the first of them.
        ("10.0.0.5, FD00::1", "10.0.0.5"),
    ] {
        assert_eq!(forwarded_email(&app, [127, 0, 0, 1], forwarded_for).await, expected_email(client), "{forwarded_for}");
    }

    // An untrusted caller's header doesn't count.
    assert_eq!(forwarded_email(&app, [203, 0, 113, 7], "2001:DB8::1").await, expected_email("203.0.113.7"));

    Ok(())
}

fn demo_trusting_any_proxy() -> Application {
    app::testing::configure().with_envs([("KOEL_DEMO", "true"), ("TRUSTED_PROXIES", "*")]).create()
}

#[laravel::test(app = demo_trusting_any_proxy)]
async fn trusting_any_proxy_takes_the_first_forwarded_address(app: Application) -> laravel::Result<()> {
    // Laravel's `*` trusts every address (0.0.0.0/0 and ::/0), so the first valid entry is the client.
    assert_eq!(
        forwarded_email(&app, [203, 0, 113, 7], "garbage, 2001:DB8::1, 198.51.100.9").await,
        expected_email("2001:DB8::1")
    );

    Ok(())
}

#[test]
fn reads_addresses_as_php_validates_them() {
    // `filter_var($ip, FILTER_VALIDATE_IP)` in PHP 8.4.
    for (address, valid) in [
        ("2001:DB8::1", true),
        ("2001:0DB8:0000:0000:0000:0000:0000:0001", true),
        ("::FFFF:203.0.113.7", true),
        ("::ffff:cb00:7107", true),
        ("::", true),
        ("1::2:3:4:5:6:7", true),
        ("1:2:3:4:5:6:7::", true),
        ("1:2:3:4:5:6:1.2.3.4", true),
        ("::1.2.3.4", true),
        ("2001:db8::01", true),
        ("fe80::1%eth0", false),
        ("01.2.3.4", false),
        ("1.2.3.04", false),
        ("1.2.3", false),
        ("2001:db8::1:2:3:4:5:6", false),
        ("2001:db8:::1", false),
        ("00001::1", false),
        ("256.1.1.1", false),
    ] {
        assert_eq!(address.parse::<std::net::IpAddr>().is_ok(), valid, "{address}");
    }
}
