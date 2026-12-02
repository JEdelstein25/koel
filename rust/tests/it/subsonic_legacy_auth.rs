//! Subsonic sign-in with a username and salted token (`u`+`t`+`s`) or password (`u`+`p`): a port
//! of tests/Feature/Subsonic/LegacyAuthTest, plus PHP's truthiness ("0" is no value) and a user
//! pending deletion. (SubsonicApiKeyTest has no token or password cases; its storage case is in
//! `subsonic.rs`.)

use app::models::{User, now};
use laravel::db;
use laravel::testing::prelude::*;
use md5::{Digest, Md5};

fn api_key(user: &User) -> String {
    user.subsonic_api_key.as_deref().expect("new users get a key").to_owned()
}

fn md5(value: &str) -> String {
    Md5::digest(value).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `/rest/ping.view?` with the pairs encoded as `Arr::query` does, plus `f=json`.
fn ping(pairs: &[(&str, &str)]) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.extend_pairs(pairs).append_pair("f", "json");
    format!("/rest/ping.view?{}", query.finish())
}

async fn assert_ok(app: &Application, pairs: &[(&str, &str)]) {
    app.get(ping(pairs))
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.status", "ok");
}

async fn assert_code(app: &Application, pairs: &[(&str, &str)], code: i64) {
    app.get(ping(pairs))
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.status", "failed")
        .assert_json_path("subsonic-response.error.code", code);
}

#[laravel::test]
async fn clear_text_and_hex_encoded_passwords(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let key = api_key(&user);
    let hex: String = key.bytes().map(|byte| format!("{byte:02x}")).collect();

    // clearTextPasswordWithEmailUsernameSucceeds, hexEncodedPasswordSucceeds
    assert_ok(&app, &[("u", &user.email), ("p", &key)]).await;
    assert_ok(&app, &[("u", &user.email), ("p", &format!("enc:{hex}"))]).await;
    assert_ok(&app, &[("u", &user.email), ("p", &format!("enc:{}", hex.to_uppercase()))]).await;
    // clearTextPasswordWithWrongKeyIsRejected, hexEncodedPasswordWithInvalidHexIsRejected
    assert_code(&app, &[("u", &user.email), ("p", "not-the-real-key")], 40).await;
    assert_code(&app, &[("u", &user.email), ("p", "enc:nothex")], 40).await;
    // A prefix of the key isn't the key...
    assert_code(&app, &[("u", &user.email), ("p", &key[..key.len() - 1])], 40).await;
    // unknownUsernameIsRejected
    assert_code(&app, &[("u", "ghost@example.com"), ("p", "anything")], 40).await;
    // "enc:30" is "0", which PHP takes for no password...
    assert_code(&app, &[("u", &user.email), ("p", "enc:30")], 10).await;
    Ok(())
}

#[laravel::test]
async fn salted_tokens(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let key = api_key(&user);

    // saltedTokenSucceeds, saltedTokenAcceptsUppercaseHexFromClient
    assert_ok(&app, &[("u", &user.email), ("t", &md5(&format!("{key}c19b2d"))), ("s", "c19b2d")]).await;
    let upper = md5(&format!("{key}C19B2D")).to_uppercase();
    assert_ok(&app, &[("u", &user.email), ("t", &upper), ("s", "C19B2D")]).await;
    // The salt is part of the hash as given, not lowercased...
    let lowered_salt = md5(&format!("{key}c19b2d"));
    assert_code(&app, &[("u", &user.email), ("t", &lowered_salt), ("s", "C19B2D")], 40).await;
    // saltedTokenWithWrongHashIsRejected
    assert_code(&app, &[("u", &user.email), ("t", &md5("wrong-key.c19b2d")), ("s", "c19b2d")], 40).await;
    // tokenWithoutSaltIsRejectedAsMissingParameter, and "0" is no salt
    let token = md5(&format!("{key}irrelevant"));
    assert_code(&app, &[("u", &user.email), ("t", &token)], 10).await;
    assert_code(&app, &[("u", &user.email), ("t", &md5(&format!("{key}0"))), ("s", "0")], 10).await;
    // Unknown user
    assert_code(&app, &[("u", "ghost@example.com"), ("t", &token), ("s", "irrelevant")], 40).await;
    Ok(())
}

#[laravel::test]
async fn credentials_in_a_post_body(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let key = api_key(&user);
    let mut body = url::form_urlencoded::Serializer::new(String::new());
    body.append_pair("u", &user.email)
        .append_pair("t", &md5(&format!("{key}abc")))
        .append_pair("s", "abc")
        .append_pair("f", "json");

    app.post("/rest/ping.view")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body.finish())
        .await
        .assert_ok()
        .assert_json_path("subsonic-response.status", "ok");
    Ok(())
}

/// tokenAuthFailsClosedWhenStoredKeyIsNull, passwordAuthFailsClosedWhenStoredKeyIsNull
#[laravel::test]
async fn sign_ins_fail_closed_when_the_stored_key_is_null(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let id = user.id;
    db::query!("UPDATE users SET subsonic_api_key = NULL, subsonic_api_key_hash = NULL WHERE id = {id}")
        .update()
        .await?;

    assert_code(&app, &[("u", &user.email), ("t", &md5("attack")), ("s", "attack")], 40).await;
    assert_code(&app, &[("u", &user.email), ("p", "anything-the-attacker-tries")], 40).await;
    Ok(())
}

/// missingUsernameIsRejectedAsMissingParameter, usernameWithoutAnyCredentialIsRejectedAsMissingParameter
#[laravel::test]
async fn missing_username_or_credential_is_code_10(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    assert_code(&app, &[("p", "anything")], 10).await;
    assert_code(&app, &[("t", "anything"), ("s", "salt")], 10).await;
    assert_code(&app, &[("u", &user.email)], 10).await;
    assert_code(&app, &[("u", "0"), ("p", &api_key(&user))], 10).await;
    Ok(())
}

/// apiKeyTakesPrecedenceOverLegacyCredentials, tokenTakesPrecedenceOverPasswordWhenBothPresent
#[laravel::test]
async fn credentials_are_tried_in_phps_order(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let key = api_key(&user);
    let token = md5(&format!("{key}c19b2d"));

    assert_ok(&app, &[("apiKey", &key), ("u", "ghost@example.com"), ("p", "anything")]).await;
    assert_ok(&app, &[("u", &user.email), ("t", &token), ("s", "c19b2d"), ("p", "wrong-but-ignored")]).await;
    // A wrong token fails even with the right password, and a wrong key with the right token...
    assert_code(&app, &[("u", &user.email), ("t", "wrong"), ("s", "c19b2d"), ("p", &key)], 40).await;
    assert_code(&app, &[("apiKey", "wrong"), ("u", &user.email), ("t", &token), ("s", "c19b2d")], 40).await;
    // A token without a salt is code 10 before the password is tried...
    assert_code(&app, &[("u", &user.email), ("t", &token), ("p", &key)], 10).await;
    Ok(())
}

#[laravel::test]
async fn a_user_pending_deletion_is_rejected(app: Application) -> laravel::Result<()> {
    let user = User::factory()
        .state(|user, _| user.deletion_requested_at(now()))
        .create()
        .await?;
    let key = api_key(&user);

    assert_code(&app, &[("u", &user.email), ("p", &key)], 40).await;
    assert_code(&app, &[("u", &user.email), ("t", &md5(&format!("{key}s"))), ("s", "s")], 40).await;
    Ok(())
}
