//! koel's token guard and token issuing (`app::http::auth`, `app::services::token_manager`),
//! checked against Sanctum: tokens PHP issued authenticate in Rust, tokens Rust issued authenticate
//! on PHP's `GET /api/me`, and the token parts of tests/Feature/AuthTest.php.

use std::path::{Path, PathBuf};

use app::http::auth::{ApiToken, ApiTokenOrQuery, audio_token_user};
use app::models::{PersonalAccessToken, User};
use app::services::token_manager;
use app::testing::SharedDatabase;
use laravel::auth::{Authenticate, Authenticated};
use laravel::db;
use laravel::model::update;
use laravel::testing::prelude::*;
use laravel::time::civil::DateTime;
use serde_json::Value;
use sha2::{Digest, Sha256};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/tokens")
        .join(name)
}

fn test_routes(route: &mut Router) {
    route.prefix("/test").group(|route| {
        // PHP's `auth` middleware...
        route
            .get("/me", async |user: Authenticated<User>| Json(json!({ "id": user.id })))
            .middleware(Authenticate::via::<ApiToken>());
        // `auth` on iTunes.viewSong, which also takes the token from the query...
        route
            .get("/itunes", async |user: Authenticated<User>| {
                Json(json!({ "id": user.id }))
            })
            .middleware(Authenticate::via::<ApiTokenOrQuery>());
        // The token check of `audio.auth` on song.play, radio.stream and songs.download...
        route.get("/play", async |request: Request| -> laravel::Result<Json<Value>> {
            let user = audio_token_user(&request).await?.ok_or_else(|| laravel::abort(401))?;
            Ok(Json(json!({ "id": user.id })))
        });
        // A route without auth, which still logs the token's user...
        route.get("/open", async || {
            Json(json!({ "user_id": laravel::context::get::<i64>("user_id") }))
        });
    });
}

fn testing() -> Application {
    app::testing::configure()
        .with_env("APP_URL", "http://localhost")
        .with_routing(|routing, _| {
            routing.api(test_routes);
        })
        .create()
}

fn sha256(value: &str) -> String {
    Sha256::digest(value.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

async fn token_row(plain_text_token: &str) -> laravel::Result<PersonalAccessToken> {
    Ok(PersonalAccessToken::find_token(plain_text_token)
        .await?
        .expect("the token exists"))
}

async fn token_count(user: &User) -> laravel::Result<usize> {
    Ok(PersonalAccessToken::of(user).get().await?.len())
}

#[laravel::test(app = testing)]
async fn tokens_php_issued_authenticate(app: Application) -> laravel::Result<()> {
    let php: Value = serde_json::from_str(&std::fs::read_to_string(fixture("php-tokens.json"))?)?;
    let user = User::factory().create().await?;
    for row in php["rows"].as_array().unwrap() {
        let (id, kind, name, token, abilities) = (
            row["id"].as_i64(),
            row["tokenable_type"].as_str(),
            row["name"].as_str(),
            row["token"].as_str(),
            row["abilities"].as_str(),
        );
        db::query!(
            "INSERT INTO personal_access_tokens (id, tokenable_type, tokenable_id, name, token, abilities)
             VALUES ({id}, {kind}, {user.id}, {name}, {token}, {abilities})"
        )
        .insert()
        .await?;
    }
    let api_token = php["token"].as_str().unwrap();
    let audio_token = php["audio-token"].as_str().unwrap();

    app.get("/api/test/me")
        .token(api_token)
        .await
        .assert_ok()
        .assert_json(json!({ "id": user.id }));
    app.get("/api/test/me")
        .token(audio_token)
        .header("accept", "application/json")
        .await
        .assert_unauthorized();
    app.get(format!("/api/test/play?t={audio_token}"))
        .await
        .assert_ok()
        .assert_json(json!({ "id": user.id }));

    // Signing out revokes PHP's tokens too (the audio token's link lives in PHP's cache)...
    token_manager::delete_composite_token(api_token).await?;
    app.get("/api/test/me")
        .token(api_token)
        .header("accept", "application/json")
        .await
        .assert_unauthorized();

    Ok(())
}

#[laravel::test]
async fn tokens_rust_issued_authenticate_on_phps_api(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_auth_tokens_rust_issued") else {
        return Ok(());
    };
    let token = shared
        .app()
        .scope(async || {
            let admin = User::first_where(User::email.eq("admin@koel.test")).await?.unwrap();
            token_manager::create_composite_token(&admin).await
        })
        .await?;

    let requests = json!([
        { "path": "/api/me", "token": token.token },
        { "path": "/api/me", "token": token.audio_token },
        { "path": format!("/api/me?t={}", token.token), "token": null },
    ]);
    let responses: Value = serde_json::from_str(&shared.php(&fixture("tokens.php"), &["get"], &requests.to_string()))?;

    assert_eq!(
        responses,
        json!([
            { "status": 200, "email": "admin@koel.test" },
            { "status": 401, "email": null },
            { "status": 401, "email": null },
        ])
    );

    Ok(())
}

#[laravel::test(app = app::testing::php_final_fixture)]
async fn bcrypt_hashes_php_wrote_verify(_app: Application) -> laravel::Result<()> {
    let admin = User::first_where(User::email.eq("admin@koel.test")).await?.unwrap();
    let hash = admin.password.expect("the admin has a password");
    assert!(hash.as_str().starts_with("$2y$10$"), "{}", hash.as_str());

    assert!(laravel::hash::check("admin-password", &hash).await);
    assert!(!laravel::hash::check("user-password", &hash).await);

    for (rounds, needs_rehash) in [("10", false), ("12", true)] {
        let app = app::testing::configure().with_env("BCRYPT_ROUNDS", rounds).create();
        let hash = hash.clone();
        assert_eq!(
            app.scope(async || laravel::hash::needs_rehash(&hash)).await,
            needs_rehash,
            "BCRYPT_ROUNDS={rounds}"
        );
    }

    Ok(())
}

#[laravel::test(app = testing)]
async fn tokens_are_issued_in_sanctums_format(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let token = token_manager::create_composite_token(&user).await?;

    for (plain, abilities) in [(&token.token, r#"["*"]"#), (&token.audio_token, r#"["audio"]"#)] {
        let (id, secret) = plain.split_once('|').unwrap();
        assert_eq!(secret.len(), 48, "{plain}");
        assert!(secret[..40].chars().all(|c| c.is_ascii_alphanumeric()), "{plain}");
        // Sanctum's generateTokenString: hash('crc32b', $entropy)...
        assert_eq!(
            secret[40..],
            format!("{:08x}", crc32fast::hash(&secret.as_bytes()[..40]))
        );

        let row = token_row(plain).await?;
        assert_eq!(row.id.to_string(), id);
        assert_eq!(row.token, sha256(secret));
        assert_eq!(row.abilities.as_deref(), Some(abilities));
        assert_eq!(row.name, "Koel");
        assert_eq!(row.tokenable_type, "App\\Models\\User");
        assert_eq!(row.tokenable_id, user.id);
        assert!(row.created.is_some() && row.expires_at.is_none() && row.last_used_at.is_none());
    }
    assert_eq!(
        serde_json::to_value(&token)?,
        json!({ "token": token.token, "audio-token": token.audio_token })
    );

    Ok(())
}

// tests/Feature/AuthTest.php

#[laravel::test(app = testing)]
async fn unauthenticated_navigate_request_redirects_to_root_instead_of_throwing(app: Application) {
    app.get("/api/test/me")
        .header("accept", "text/html")
        .await
        .assert_redirect_to("http://localhost");
}

#[laravel::test(app = testing)]
async fn unauthenticated_json_request_returns_clean_unauthorized(app: Application) {
    let response = app.get("/api/test/me").header("accept", "application/json").await;

    response.assert_unauthorized();
    assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
}

#[laravel::test(app = testing)]
async fn audio_token_cannot_access_api_as_bearer_token(app: Application) -> laravel::Result<()> {
    let token = token_manager::create_composite_token(&User::factory().create().await?).await?;

    app.get("/api/test/me")
        .token(&token.audio_token)
        .header("accept", "application/json")
        .await
        .assert_unauthorized();

    Ok(())
}

#[laravel::test(app = testing)]
async fn tokens_cannot_access_api_as_query_parameter(app: Application) -> laravel::Result<()> {
    let token = token_manager::create_composite_token(&User::factory().create().await?).await?;

    for plain in [&token.audio_token, &token.token] {
        for name in ["t", "api_token"] {
            app.get(format!("/api/test/me?{name}={plain}"))
                .header("accept", "application/json")
                .await
                .assert_unauthorized();
        }
    }

    Ok(())
}

#[laravel::test(app = testing)]
async fn audio_token_streams_as_query_parameter(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let token = token_manager::create_composite_token(&user).await?;

    for query in [
        format!("t={}", token.audio_token),
        format!("api_token={}", token.audio_token),
        // PHP's `?:` passes over "0"...
        format!("api_token=0&t={}", token.audio_token),
    ] {
        app.get(format!("/api/test/play?{query}"))
            .await
            .assert_ok()
            .assert_json(json!({ "id": user.id }));
    }
    app.get("/api/test/play").token(&token.audio_token).await.assert_ok();
    // The API token can do everything, audio included...
    app.get(format!("/api/test/play?t={}", token.token)).await.assert_ok();
    // A bearer token wins over the query, even when it authenticates no one...
    app.get(format!("/api/test/play?t={}", token.audio_token))
        .token("1|nope")
        .await
        .assert_unauthorized();
    app.get("/api/test/play").await.assert_unauthorized();

    // iTunes.viewSong takes the API token from the query, but not the audio token...
    app.get(format!("/api/test/itunes?api_token={}", token.token))
        .await
        .assert_ok()
        .assert_json(json!({ "id": user.id }));
    app.get(format!("/api/test/itunes?t={}", token.audio_token))
        .header("accept", "application/json")
        .await
        .assert_unauthorized();

    Ok(())
}

#[laravel::test(app = testing)]
async fn log_out(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let token = token_manager::create_composite_token(&user).await?;
    assert_eq!(token_count(&user).await?, 2); // 1 for API, 1 for audio token

    token_manager::delete_composite_token(&token.token).await?;

    assert_eq!(token_count(&user).await?, 0);

    Ok(())
}

#[laravel::test(app = testing)]
async fn log_out_other_sessions(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let other = User::factory().create().await?;
    let current = token_manager::create_composite_token(&user).await?;
    token_manager::create_composite_token(&user).await?;
    token_manager::create_composite_token(&user).await?;
    token_manager::create_composite_token(&other).await?;
    assert_eq!(token_count(&user).await?, 6);

    token_manager::destroy_other_sessions(&user, &current.token).await?;

    assert_eq!(token_count(&user).await?, 2);
    assert!(PersonalAccessToken::find_token(&current.token).await?.is_some());
    assert!(PersonalAccessToken::find_token(&current.audio_token).await?.is_some());
    assert_eq!(token_count(&other).await?, 2);

    token_manager::destroy_tokens(&user).await?;
    assert_eq!(token_count(&user).await?, 0);
    assert_eq!(token_count(&other).await?, 2);

    Ok(())
}

// Sanctum's guard

#[laravel::test(app = testing)]
async fn the_guard_finds_tokens_as_sanctum_does(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let token = token_manager::create_token(&user, &["*"]).await?;
    let plain = token.plain_text_token.clone();
    let (id, secret) = plain.split_once('|').unwrap();
    let me = |authorization: String| {
        app.get("/api/test/me")
            .header("authorization", authorization)
            .header("accept", "application/json")
    };

    for authorization in [
        format!("Bearer {plain}"),
        format!("bearer {plain}"),
        // Laravel's bearerToken(): after the last "Bearer ", up to a comma...
        format!("Basic Zm9vOmJhcg==, Bearer {plain}"),
        format!("Bearer {plain},Basic Zm9vOmJhcg=="),
        // Without an ID, Sanctum looks the token up by its hash...
        format!("Bearer {secret}"),
        // Every engine matches these IDs to the row in PHP...
        format!("Bearer  {plain}"),
        format!("Bearer {id} |{secret}"),
        format!("Bearer 0{id}|{secret}"),
        format!("Bearer +{id}|{secret}"),
    ] {
        me(authorization.clone())
            .await
            .assert_ok()
            .assert_json(json!({ "id": user.id }));
    }
    let other_id = token.access_token.id + 1;
    for authorization in [
        format!("Bearer {id}|{}x", &secret[..47]),
        format!("Bearer {other_id}|{secret}"),
        format!("Bearer x|{secret}"),
        format!("Bearer {id}abc|{secret}"),
        format!("Token {plain}"),
        "Bearer 0".to_owned(),
        "Bearer ".to_owned(),
    ] {
        me(authorization.clone()).await.assert_unauthorized();
    }

    // A token that has expired, or whose user is gone, authenticates no one...
    let mut row = token.access_token.clone();
    let past = DateTime::constant(2020, 1, 1, 0, 0, 0, 0);
    update!(row { expires_at: Some(past) }).await?;
    me(format!("Bearer {plain}")).await.assert_unauthorized();
    let future = DateTime::constant(2999, 1, 1, 0, 0, 0, 0);
    update!(row {
        expires_at: Some(future)
    })
    .await?;
    me(format!("Bearer {plain}")).await.assert_ok();
    update!(row { tokenable_id: 999_999 }).await?;
    me(format!("Bearer {plain}")).await.assert_unauthorized();

    Ok(())
}

#[laravel::test(app = testing)]
async fn last_used_at_is_recorded_at_most_once_a_minute(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let token = token_manager::create_token(&user, &["*"]).await?.plain_text_token;

    app.get("/api/test/me").token(&token).await.assert_ok();
    let first = token_row(&token).await?;
    let used = first.last_used_at.expect("the use is recorded");
    assert_eq!(first.updated, Some(used));

    let mut row = first.clone();
    let recently = used.checked_sub(laravel::time::Span::new().seconds(30)).unwrap();
    update!(row {
        last_used_at: Some(recently)
    })
    .await?;
    app.get("/api/test/me").token(&token).await.assert_ok();
    assert_eq!(token_row(&token).await?.last_used_at, Some(recently));

    let earlier = used.checked_sub(laravel::time::Span::new().minutes(2)).unwrap();
    update!(row {
        last_used_at: Some(earlier)
    })
    .await?;
    app.get("/api/test/me").token(&token).await.assert_ok();
    assert!(token_row(&token).await?.last_used_at > Some(earlier));

    Ok(())
}

#[laravel::test(app = testing)]
async fn routes_without_auth_know_the_tokens_user(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let token = token_manager::create_composite_token(&user).await?;

    app.get("/api/test/open")
        .token(&token.audio_token)
        .await
        .assert_json(json!({ "user_id": user.id }));
    app.get("/api/test/open").await.assert_json(json!({ "user_id": null }));
    app.get("/api/test/open")
        .token("1|nope")
        .await
        .assert_json(json!({ "user_id": null }));

    Ok(())
}

#[laravel::test(app = testing)]
async fn refreshing_the_api_token_keeps_the_audio_token(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let token = token_manager::create_composite_token(&user).await?;

    let refreshed = token_manager::refresh_api_token(&token.token).await?.plain_text_token;

    app.get("/api/test/me")
        .token(&token.token)
        .header("accept", "application/json")
        .await
        .assert_unauthorized();
    app.get("/api/test/me")
        .token(&refreshed)
        .await
        .assert_ok()
        .assert_json(json!({ "id": user.id }));
    assert_eq!(token_count(&user).await?, 2);

    // The audio token now goes with the new API token...
    token_manager::delete_composite_token(&refreshed).await?;
    assert_eq!(token_count(&user).await?, 0);

    Ok(())
}
