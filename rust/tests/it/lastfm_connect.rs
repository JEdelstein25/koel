//! Port of tests/Feature/LastfmTest.php: the Last.fm connect flow's routes, with Last.fm's
//! `auth.getSession` faked. The callback's page is checked byte for byte against the Blade view
//! PHP renders.

use app::models::{Organization, PersonalAccessToken, User, UserPreferences};
use app::services::token_manager;
use laravel::http::client;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::json;

fn with_lastfm() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", "http://localhost"),
            ("LASTFM_API_KEY", "foo"),
            ("LASTFM_API_SECRET", "bar"),
        ])
        .create()
}

fn without_secret() -> Application {
    app::testing::configure()
        .with_envs([("LASTFM_API_KEY", "foo"), ("LASTFM_API_SECRET", "")])
        .create()
}

/// PHP's `create_user()`, whose factory connects the user to Last.fm.
async fn create_user(session_key: Option<&str>) -> laravel::Result<User> {
    let preferences = UserPreferences::default()
        .set("lastfm_session_key", json!(session_key))?
        .to_column()?;

    create!(User {
        organization_id: Organization::default_organization().await?.id,
        name: "Last.fm User",
        email: format!("{}@koel.test", laravel::str::random(12)),
        password: "secret-password",
        preferences: preferences,
    })
    .await
}

async fn token(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

async fn session_key(user: &User) -> laravel::Result<Option<String>> {
    Ok(User::find_or_fail(user.id)
        .await?
        .decoded_preferences()?
        .lastfm_session_key)
}

fn query_value(url: &str, name: &str) -> Option<String> {
    url::Url::parse(url)
        .unwrap()
        .query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

/// Starts the flow as the user, as the Vue app does, and returns the state Last.fm will send back.
async fn start_connect_flow(app: &Application, user: &User) -> laravel::Result<String> {
    let response = app
        .get("/api/lastfm/authorization-url")
        .token(token(user).await?)
        .header("accept", "application/json")
        .await;
    let url = response.json()["url"].as_str().unwrap().to_owned();

    Ok(query_value(&query_value(&url, "cb").unwrap(), "state").unwrap())
}

fn fake_session_key_exchange(session_key: Option<&str>) -> client::HttpFake {
    let body = match session_key {
        Some(key) => json!({ "session": { "key": key } }),
        None => json!({ "error": 4, "message": "Invalid token" }),
    };

    client::fake()
        .with(
            "ws.audioscrobbler.com/*",
            client::response()
                .body(body.to_string())
                .header("content-type", "application/json"),
        )
        .prevent_stray_requests()
}

#[laravel::test(app = with_lastfm)]
async fn set_session_key(app: Application) -> laravel::Result<()> {
    let user = create_user(None).await?;

    app.post("/api/lastfm/session-key")
        .token(token(&user).await?)
        .json(json!({ "key": "foo" }))
        .await
        .assert_no_content();

    assert_eq!(session_key(&user).await?.as_deref(), Some("foo"));
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn set_session_key_requires_a_key(app: Application) -> laravel::Result<()> {
    let user = create_user(Some("old")).await?;

    app.post("/api/lastfm/session-key")
        .token(token(&user).await?)
        .header("accept", "application/json")
        .json(json!({ "key": "" }))
        .await
        .assert_status(422)
        .assert_json(json!({
            "message": "The key field is required.",
            "errors": { "key": ["The key field is required."] },
        }));

    assert_eq!(session_key(&user).await?.as_deref(), Some("old"));
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn get_authorization_url(app: Application) -> laravel::Result<()> {
    let user = create_user(None).await?;
    let response = app
        .get("/api/lastfm/authorization-url")
        .token(token(&user).await?)
        .await;
    response.assert_ok().assert_header("content-type", "application/json");
    let url = response.json()["url"].as_str().unwrap().to_owned();

    let authorization = url::Url::parse(&url).unwrap();
    let callback = url::Url::parse(&query_value(&url, "cb").unwrap()).unwrap();
    let keys: Vec<String> = callback.query_pairs().map(|(key, _)| key.into_owned()).collect();

    assert_eq!(
        format!(
            "{}://{}{}",
            authorization.scheme(),
            authorization.host_str().unwrap(),
            authorization.path()
        ),
        "https://www.last.fm/api/auth/"
    );
    assert_eq!(query_value(&url, "api_key").as_deref(), Some("foo"));
    assert_eq!(callback.path(), "/lastfm/callback");
    assert_eq!(keys, ["state"]);
    assert_eq!(PersonalAccessToken::of(&user).get().await?.len(), 1);
    // PHP's JSON escapes slashes...
    assert!(response.text().starts_with(r#"{"url":"https:\/\/www.last.fm\/api\/auth\/?api_key=foo&cb=http%3A%2F%2Flocalhost%2Flastfm%2Fcallback%3Fstate%3D"#), "{}", response.text());
    Ok(())
}

#[laravel::test(app = without_secret)]
async fn get_authorization_url_when_lastfm_is_not_configured(app: Application) -> laravel::Result<()> {
    let user = create_user(None).await?;

    app.get("/api/lastfm/authorization-url")
        .token(token(&user).await?)
        .header("accept", "application/json")
        .await
        .assert_status(501)
        .assert_json(json!({ "message": "Koel is not configured to use with Last.fm yet." }));
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn callback_stores_session_key_for_the_user_who_started_the_flow(app: Application) -> laravel::Result<()> {
    let user = create_user(None).await?;
    let state = start_connect_flow(&app, &user).await?;
    let http = fake_session_key_exchange(Some("my-session-key"));

    let response = app
        .get(format!("/lastfm/callback?token=lastfm-token&state={state}"))
        .await;
    response
        .assert_ok()
        .assert_header("content-type", "text/html; charset=utf-8");

    assert_eq!(session_key(&user).await?.as_deref(), Some("my-session-key"));
    http.assert_sent(|request| {
        app::testing::sent_query(request).get("method").map(String::as_str) == Some("auth.getSession")
            && app::testing::sent_query(request).get("token").map(String::as_str) == Some("lastfm-token")
    });

    // The page is PHP's Blade view, which renders as its file...
    let blade = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../resources/views/lastfm/callback.blade.php"),
    )?;
    assert_eq!(response.text(), blade);
    // ...as the legacy app shows, where it runs.
    if let Some(legacy) = app::testing::legacy_php() {
        let output = std::process::Command::new("php")
            .args([
                "artisan",
                "tinker",
                "--execute",
                "echo view('lastfm.callback')->render();",
            ])
            .current_dir(legacy)
            .output()?;
        assert_eq!(String::from_utf8(output.stdout)?, response.text());
    }
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn callback_rejects_unknown_state(app: Application) -> laravel::Result<()> {
    let _http = fake_session_key_exchange(Some("my-session-key"));

    app.get("/lastfm/callback?token=lastfm-token&state=unknown")
        .await
        .assert_forbidden()
        .assert_see("Invalid or expired state.");
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn callback_rejects_reused_state(app: Application) -> laravel::Result<()> {
    let state = start_connect_flow(&app, &create_user(None).await?).await?;
    let _http = fake_session_key_exchange(Some("my-session-key"));

    let url = format!("/lastfm/callback?token=lastfm-token&state={state}");
    app.get(&url).await.assert_ok();
    app.get(&url).await.assert_forbidden();
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn callback_rejects_expired_state(app: Application) -> laravel::Result<()> {
    let state = start_connect_flow(&app, &create_user(None).await?).await?;
    let _http = fake_session_key_exchange(Some("my-session-key"));

    app.travel(11.minutes());

    app.get(format!("/lastfm/callback?token=lastfm-token&state={state}"))
        .await
        .assert_forbidden();
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn failed_session_key_exchange_still_consumes_state(app: Application) -> laravel::Result<()> {
    let user = create_user(None).await?;
    let state = start_connect_flow(&app, &user).await?;
    let _http = fake_session_key_exchange(None);

    let url = format!("/lastfm/callback?token=bad-token&state={state}");
    app.get(&url).await.assert_server_error();
    app.get(&url).await.assert_forbidden();

    assert_eq!(session_key(&user).await?, None);
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn callback_without_token_or_state(app: Application) -> laravel::Result<()> {
    // A browser goes back where it came from, or home...
    app.get("/lastfm/callback?token=t")
        .header("referer", "http://localhost/#/settings")
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/#/settings");
    app.get("/lastfm/callback?token=t&state=%20")
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost");

    // ...and a JSON client gets the errors.
    let response = app.get("/lastfm/callback").header("accept", "application/json").await;
    response.assert_status(422);
    assert_eq!(
        response.json(),
        json!({
            "message": "The token field is required. (and 1 more error)",
            "errors": {
                "token": ["The token field is required."],
                "state": ["The state field is required."],
            },
        })
    );
    Ok(())
}

#[laravel::test(app = with_lastfm)]
async fn disconnect_user(app: Application) -> laravel::Result<()> {
    let user = create_user(Some("my-key")).await?;
    assert!(session_key(&user).await?.is_some());

    app.delete("/api/lastfm/disconnect")
        .token(token(&user).await?)
        .await
        .assert_no_content();

    assert_eq!(session_key(&user).await?, None::<String>);
    Ok(())
}
