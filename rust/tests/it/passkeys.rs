//! Passkey registration, login and management: tests/Feature/Auth/PasskeyTest.php, with a software
//! authenticator (ES256, "none" attestation) where PHP's test mocks laravel/passkeys' actions, plus
//! known-answer checks against PHP: a passkey PHP registered signs in on Rust, and one Rust
//! registered signs in on PHP.

use std::path::Path;

use app::models::{Organization, Passkey, User};
use app::services::webauthn::{Credential, b64u, b64u_decode};
use app::services::{passkey_service, two_factor_authenticator as two_factor};
use app::testing::SharedDatabase;
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const ORIGIN: &str = "http://localhost";

fn passkey_app() -> Application {
    app::testing::configure().with_env("APP_URL", ORIGIN).create()
}

fn demo() -> Application {
    app::testing::configure()
        .with_env("APP_URL", ORIGIN)
        .with_env("KOEL_DEMO", "true")
        .create()
}

/// A software passkey, as the parity corpus's (verify/corpus/_auth.py) and PHP's
/// (tests/fixtures/passkeys/legacy.php) authenticators.
struct Authenticator {
    key: SigningKey,
    credential_id: Vec<u8>,
}

impl Authenticator {
    fn new(seed: u8) -> Self {
        Self {
            key: SigningKey::from_slice(&[seed; 32]).unwrap(),
            credential_id: format!("rust-test-credential-{seed}").into_bytes(),
        }
    }

    fn cose_key(&self) -> Vec<u8> {
        let point = self.key.verifying_key().to_sec1_point(false);
        let (x, y) = (point.as_bytes()[1..33].to_vec(), point.as_bytes()[33..65].to_vec());

        cbor_map(&[
            (cbor_int(1), cbor_int(2)),
            (cbor_int(3), cbor_int(-7)),
            (cbor_int(-1), cbor_int(1)),
            (cbor_int(-2), cbor_bytes(&x)),
            (cbor_int(-3), cbor_bytes(&y)),
        ])
    }

    /// What `navigator.credentials.create()` returns for these registration options.
    fn register(&self, options: &Value, origin: &str) -> Value {
        let rp_id = options["rp"]["id"].as_str().unwrap();
        let auth_data = [
            Sha256::digest(rp_id.as_bytes()).as_slice(),
            &[0x45],
            &0u32.to_be_bytes(),
            &[0; 16],
            &(self.credential_id.len() as u16).to_be_bytes(),
            &self.credential_id,
            &self.cose_key(),
        ]
        .concat();
        let attestation = cbor_map(&[
            (cbor_text("fmt"), cbor_text("none")),
            (cbor_text("attStmt"), cbor_map(&[])),
            (cbor_text("authData"), cbor_bytes(&auth_data)),
        ]);

        json!({
            "id": b64u(&self.credential_id),
            "rawId": b64u(&self.credential_id),
            "type": "public-key",
            "response": {
                "clientDataJSON": b64u(&client_data("webauthn.create", &options["challenge"], origin)),
                "attestationObject": b64u(&attestation),
                "transports": ["internal"],
            },
        })
    }

    /// What `navigator.credentials.get()` returns for these request options.
    fn sign_in(&self, options: &Value, user_handle: &str, counter: u32, origin: &str) -> Value {
        let client_data = client_data("webauthn.get", &options["challenge"], origin);
        let rp_id = options["rpId"].as_str().unwrap();
        let auth_data = [Sha256::digest(rp_id.as_bytes()).as_slice(), &[0x05], &counter.to_be_bytes()].concat();
        let signature: Signature = self.key.sign(&[auth_data.as_slice(), &Sha256::digest(&client_data)].concat());

        json!({
            "id": b64u(&self.credential_id),
            "rawId": b64u(&self.credential_id),
            "type": "public-key",
            "response": {
                "clientDataJSON": b64u(&client_data),
                "authenticatorData": b64u(&auth_data),
                "signature": b64u(signature.to_der().as_bytes()),
                "userHandle": user_handle,
            },
        })
    }
}

fn client_data(kind: &str, challenge: &Value, origin: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({ "type": kind, "challenge": challenge, "origin": origin, "crossOrigin": false })).unwrap()
}

fn cbor_head(major: u8, n: u64) -> Vec<u8> {
    match n {
        0..24 => vec![major << 5 | n as u8],
        24..0x100 => vec![major << 5 | 24, n as u8],
        _ => [&[major << 5 | 25][..], &(n as u16).to_be_bytes()].concat(),
    }
}

fn cbor_int(n: i64) -> Vec<u8> {
    if n >= 0 { cbor_head(0, n as u64) } else { cbor_head(1, (-1 - n) as u64) }
}

fn cbor_bytes(bytes: &[u8]) -> Vec<u8> {
    [cbor_head(2, bytes.len() as u64), bytes.to_vec()].concat()
}

fn cbor_text(text: &str) -> Vec<u8> {
    [cbor_head(3, text.len() as u64), text.as_bytes().to_vec()].concat()
}

fn cbor_map(entries: &[(Vec<u8>, Vec<u8>)]) -> Vec<u8> {
    let mut map = cbor_head(5, entries.len() as u64);
    for (key, value) in entries {
        map.extend_from_slice(key);
        map.extend_from_slice(value);
    }
    map
}

async fn create_user() -> laravel::Result<User> {
    let organization = Organization::default_organization().await?;
    let user = create!(User {
        organization_id: &organization.id,
        name: "Koel",
        email: "koel@koel.dev",
        password: "secret",
    })
    .await?;

    User::find_or_fail(user.id).await
}

/// Registers the authenticator's passkey for the user through the routes; returns its row.
async fn register(app: &Application, user: &User, authenticator: &Authenticator) -> Passkey {
    let options = app
        .post("/api/me/passkeys/registration-options")
        .acting_as(user)
        .json(json!({ "password": "secret" }))
        .await;
    options.assert_ok();

    let response = app
        .post("/api/me/passkeys")
        .acting_as(user)
        .json(json!({ "name": "MacBook", "credential": authenticator.register(&options.json(), ORIGIN) }))
        .await;
    response.assert_created();

    Passkey::find_or_fail(response.json()["id"].as_i64().unwrap()).await.unwrap()
}

async fn login_options(app: &Application) -> (Value, String) {
    let response = app.get("/api/me/passkey-login-options").await;
    response.assert_ok();
    let body = response.json();

    (body["options"].clone(), body["login_token"].as_str().unwrap().to_owned())
}

fn handle(user: &User) -> String {
    b64u(&passkey_service::user_handle(user))
}

#[laravel::test(app = passkey_app)]
async fn login_options_ask_for_any_discoverable_passkey(app: Application) -> laravel::Result<()> {
    let (options, login_token) = login_options(&app).await;

    assert_eq!(login_token.len(), 32);
    assert_eq!(b64u_decode(options["challenge"].as_str().unwrap()).unwrap().len(), 32);
    assert_eq!(options["rpId"], "localhost");
    assert_eq!(options["allowCredentials"], json!([]));
    assert_eq!(options["userVerification"], "required");
    assert_eq!(options["timeout"], 60000);

    Ok(())
}

/// A registered passkey signs in once per login token, with a growing counter; the counter and
/// the time of use are saved.
#[laravel::test(app = passkey_app)]
async fn log_in_with_a_passkey(app: Application) -> laravel::Result<()> {
    let user = create_user().await?;
    let authenticator = Authenticator::new(1);
    register(&app, &user, &authenticator).await;

    let (options, login_token) = login_options(&app).await;
    let credential = authenticator.sign_in(&options, &handle(&user), 7, ORIGIN);
    let response = app
        .post("/api/me/passkey-login")
        .json(json!({ "login_token": login_token, "credential": credential }))
        .await;
    response.assert_ok();
    assert!(response.json()["token"].is_string());
    assert!(response.json()["audio-token"].is_string());

    let passkey = Passkey::first_where(Passkey::user_id.eq(user.id)).await?.unwrap();
    assert_eq!(passkey.credential["counter"], 7);
    assert!(passkey.last_used_at.is_some());

    // The login token is used up.
    app.post("/api/me/passkey-login")
        .json(json!({ "login_token": login_token, "credential": credential }))
        .await
        .assert_unauthorized();

    // A replayed counter is refused.
    let (options, login_token) = login_options(&app).await;
    app.post("/api/me/passkey-login")
        .json(json!({ "login_token": login_token, "credential": authenticator.sign_in(&options, &handle(&user), 7, ORIGIN) }))
        .await
        .assert_unprocessable()
        .assert_json_path("errors.credential.0", json!("Unable to verify this passkey."));

    Ok(())
}

#[laravel::test(app = passkey_app)]
async fn log_in_with_a_passkey_skips_the_two_factor_challenge(app: Application) -> laravel::Result<()> {
    let mut user = create_user().await?;
    let authenticator = Authenticator::new(2);
    register(&app, &user, &authenticator).await;
    two_factor::enroll(&mut user).await?;
    two_factor::confirm(&mut user, two_factor::generate_recovery_codes()).await?;

    let (options, login_token) = login_options(&app).await;
    let response = app
        .post("/api/me/passkey-login")
        .json(json!({ "login_token": login_token, "credential": authenticator.sign_in(&options, &handle(&user), 1, ORIGIN) }))
        .await;
    response.assert_ok();
    assert!(response.json()["token"].is_string());
    assert!(response.json().get("two_factor").is_none());

    Ok(())
}

#[laravel::test(app = passkey_app)]
async fn log_in_with_an_unknown_login_token(app: Application) -> laravel::Result<()> {
    let user = create_user().await?;
    let authenticator = Authenticator::new(3);
    register(&app, &user, &authenticator).await;
    let (options, _) = login_options(&app).await;

    app.post("/api/me/passkey-login")
        .json(json!({ "login_token": "unknown", "credential": authenticator.sign_in(&options, &handle(&user), 1, ORIGIN) }))
        .await
        .assert_unauthorized()
        .assert_json_path("message", json!("Invalid credentials"));

    Ok(())
}

/// A signature by another key, and a passkey nobody registered, don't sign in.
#[laravel::test(app = passkey_app)]
async fn log_in_with_a_passkey_that_does_not_verify(app: Application) -> laravel::Result<()> {
    let user = create_user().await?;
    let authenticator = Authenticator::new(4);
    let passkey = register(&app, &user, &authenticator).await;

    let impostor = Authenticator {
        key: SigningKey::from_slice(&[9; 32]).unwrap(),
        credential_id: authenticator.credential_id.clone(),
    };
    let (options, login_token) = login_options(&app).await;
    app.post("/api/me/passkey-login")
        .json(json!({ "login_token": login_token, "credential": impostor.sign_in(&options, &handle(&user), 1, ORIGIN) }))
        .await
        .assert_unprocessable()
        .assert_json_path("errors.credential.0", json!("Unable to verify this passkey."));

    let (options, login_token) = login_options(&app).await;
    app.post("/api/me/passkey-login")
        .json(json!({ "login_token": login_token, "credential": Authenticator::new(5).sign_in(&options, &handle(&user), 1, ORIGIN) }))
        .await
        .assert_unprocessable()
        .assert_json_path(
            "errors.credential.0",
            json!("Passkey not recognized. It may have been removed from your account."),
        );
    assert_eq!(Passkey::find_or_fail(passkey.id).await?.credential["counter"], 0);

    Ok(())
}

/// cose-lib reads a DER signature its own way: one it can't read is an exception koel doesn't
/// catch (500), and bytes after `s` inside the sequence are ignored.
#[laravel::test(app = passkey_app)]
async fn log_in_with_a_signature_as_cose_lib_reads_it(app: Application) -> laravel::Result<()> {
    let user = create_user().await?;
    let authenticator = Authenticator::new(6);
    register(&app, &user, &authenticator).await;
    let with_signature = |mut credential: Value, der: &[u8]| {
        credential["response"]["signature"] = json!(b64u(der));
        credential
    };

    let (options, login_token) = login_options(&app).await;
    let credential = authenticator.sign_in(&options, &handle(&user), 1, ORIGIN);
    app.post("/api/me/passkey-login")
        .json(json!({ "login_token": login_token, "credential": with_signature(credential, &[0x30, 0x01, 0x00]) }))
        .await
        .assert_server_error();

    let (options, login_token) = login_options(&app).await;
    let credential = authenticator.sign_in(&options, &handle(&user), 2, ORIGIN);
    let der = b64u_decode(credential["response"]["signature"].as_str().unwrap()).unwrap();
    let padded = [&[der[0], der[1] + 2], &der[2..], &[0, 0]].concat();
    app.post("/api/me/passkey-login")
        .json(json!({ "login_token": login_token, "credential": with_signature(credential, &padded) }))
        .await
        .assert_ok();

    Ok(())
}

/// Passkey input is `$request->all()`: the body, then the query string for the keys it lacks.
#[laravel::test(app = passkey_app)]
async fn passkey_input_includes_the_query_string(app: Application) -> laravel::Result<()> {
    let user = create_user().await?;
    let authenticator = Authenticator::new(7);
    register(&app, &user, &authenticator).await;

    let (options, login_token) = login_options(&app).await;
    app.post(format!("/api/me/passkey-login?login_token={login_token}"))
        .json(json!({ "credential": authenticator.sign_in(&options, &handle(&user), 1, ORIGIN) }))
        .await
        .assert_ok();

    // The body's password wins, and a null credential still asks for a passkey.
    app.post("/api/me/passkeys/registration-options?password=secret")
        .acting_as(&user)
        .json(json!({ "password": "wrong" }))
        .await
        .assert_unprocessable();
    app.post("/api/me/passkeys/registration-options?password=secret")
        .acting_as(&user)
        .json(json!({ "credential": null }))
        .await
        .assert_unprocessable()
        .assert_json_path("errors.credential.0", json!("The credential field is required."));
    app.post("/api/me/passkeys/registration-options?password=secret")
        .acting_as(&user)
        .json(json!({}))
        .await
        .assert_ok();

    Ok(())
}

#[laravel::test(app = passkey_app)]
async fn log_in_with_an_unreadable_or_incomplete_credential(app: Application) -> laravel::Result<()> {
    let (_, login_token) = login_options(&app).await;

    app.post("/api/me/passkey-login")
        .json(json!({
            "login_token": login_token,
            "credential": { "id": "x", "rawId": "y", "type": "public-key", "response": { "signature": "AA" } },
        }))
        .await
        .assert_unprocessable()
        .assert_exact_json(json!({
            "message": "Invalid passkey credential.",
            "errors": { "credential": ["Invalid passkey credential."] },
        }));

    // PHP's messages, every field in rule order (from the legacy app's answer to the same body).
    app.post("/api/me/passkey-login")
        .json(json!({ "login_token": 5, "credential": { "id": 1, "rawId": [], "type": "x", "response": "s" } }))
        .await
        .assert_unprocessable()
        .assert_exact_json(json!({
            "message": "The login token must be a string. (and 4 more errors)",
            "errors": {
                "login_token": ["The login token must be a string."],
                "credential.id": ["The credential.id must be a string."],
                "credential.rawId": ["The credential.raw id field is required."],
                "credential.type": ["The selected credential.type is invalid."],
                "credential.response": ["The credential.response must be an array."],
            },
        }));

    Ok(())
}

#[laravel::test(app = passkey_app)]
async fn list_own_passkeys(app: Application) -> laravel::Result<()> {
    let user = create_user().await?;
    create!(Passkey::factory() { user: &user }).await?;
    let passkey = create!(Passkey::factory() {
        user: &user,
        credential: json!({ "aaguid": "fbfc3007-154e-4ecc-8c0b-6e020557d7bd" }),
    })
    .await?;
    Passkey::factory().create().await?;

    let response = app.get("/api/me/passkeys").acting_as(&user).await;
    response.assert_ok();
    let body = response.json();
    assert_eq!(body.as_array().unwrap().len(), 2);
    assert_eq!(body[0]["authenticator"], Value::Null);
    assert_eq!(body[1]["type"], "passkeys");
    assert_eq!(body[1]["id"], passkey.id);
    assert_eq!(body[1]["name"], passkey.name.as_str());
    assert_eq!(body[1]["authenticator"], "Apple Passwords");
    assert_eq!(body[1]["last_used_at"], Value::Null);
    assert!(body[1]["created_at"].as_str().unwrap().ends_with(".000000Z"));

    Ok(())
}

/// Registration options carry the user's handle and exclude their passkeys; the stored credential
/// is laravel/passkeys' `CredentialRecord`.
#[laravel::test(app = passkey_app)]
async fn register_a_passkey(app: Application) -> laravel::Result<()> {
    let user = create_user().await?;
    let authenticator = Authenticator::new(6);
    let passkey = register(&app, &user, &authenticator).await;

    assert_eq!(passkey.name, "MacBook");
    assert_eq!(passkey.credential_id, b64u(&authenticator.credential_id));
    assert_eq!(
        passkey.credential,
        json!({
            "publicKeyCredentialId": b64u(&authenticator.credential_id),
            "type": "public-key",
            "transports": ["internal"],
            "attestationType": "none",
            "trustPath": [],
            "aaguid": "00000000-0000-0000-0000-000000000000",
            "credentialPublicKey": b64u(&authenticator.cose_key()),
            "userHandle": handle(&user),
            "counter": 0,
            "backupEligible": false,
            "backupStatus": false,
            "uvInitialized": true,
        })
    );

    let options = app
        .post("/api/me/passkeys/registration-options")
        .acting_as(&user)
        .json(json!({ "password": "secret" }))
        .await
        .json();
    assert_eq!(options["rp"], json!({ "id": "localhost", "name": "localhost" }));
    assert_eq!(
        options["user"],
        json!({ "id": handle(&user), "name": "koel@koel.dev", "displayName": "Koel" })
    );
    assert_eq!(
        options["excludeCredentials"],
        json!([{ "type": "public-key", "id": passkey.credential_id }])
    );

    // The same authenticator can't be registered twice.
    app.post("/api/me/passkeys")
        .acting_as(&user)
        .json(json!({ "name": "Again", "credential": authenticator.register(&options, ORIGIN) }))
        .await
        .assert_unprocessable()
        .assert_json_path("errors.credential.0", json!("Unable to register this passkey."));

    Ok(())
}

#[laravel::test(app = passkey_app)]
async fn get_registration_options_with_a_wrong_password(app: Application) -> laravel::Result<()> {
    let user = create_user().await?;

    for body in [json!({ "password": "wrong" }), json!({})] {
        app.post("/api/me/passkeys/registration-options")
            .acting_as(&user)
            .json(body)
            .await
            .assert_unprocessable()
            .assert_exact_json(json!({ "message": "Wrong password.", "errors": { "password": ["Wrong password."] } }));
    }

    Ok(())
}

#[laravel::test(app = passkey_app)]
async fn get_registration_options_with_two_factor_enabled(app: Application) -> laravel::Result<()> {
    let mut user = create_user().await?;
    two_factor::enroll(&mut user).await?;
    let codes = two_factor::generate_recovery_codes();
    two_factor::confirm(&mut user, codes.clone()).await?;

    app.post("/api/me/passkeys/registration-options")
        .acting_as(&user)
        .json(json!({ "password": "secret" }))
        .await
        .assert_unprocessable()
        .assert_json_path("errors.code.0", json!("Wrong two-factor code."));

    app.post("/api/me/passkeys/registration-options")
        .acting_as(&user)
        .json(json!({ "password": "secret", "code": codes[0] }))
        .await
        .assert_ok();

    Ok(())
}

/// A user with a passkey confirms who they are with it, against the confirmation options; a
/// passkey of someone else doesn't do.
#[laravel::test(app = passkey_app)]
async fn get_registration_options_confirming_with_a_passkey(app: Application) -> laravel::Result<()> {
    let user = create_user().await?;
    let authenticator = Authenticator::new(7);
    let passkey = register(&app, &user, &authenticator).await;

    let options = app.get("/api/me/passkeys/confirmation-options").acting_as(&user).await;
    options.assert_ok();
    assert_eq!(
        options.json()["allowCredentials"],
        json!([{ "type": "public-key", "id": passkey.credential_id }])
    );

    app.post("/api/me/passkeys/registration-options")
        .acting_as(&user)
        .json(json!({ "credential": authenticator.sign_in(&options.json(), &handle(&user), 1, ORIGIN) }))
        .await
        .assert_ok()
        .assert_json_path("user.name", json!("koel@koel.dev"));

    let other = User::factory().create().await?;
    let options = app.get("/api/me/passkeys/confirmation-options").acting_as(&other).await.json();
    app.post("/api/me/passkeys/registration-options")
        .acting_as(&other)
        .json(json!({ "credential": authenticator.sign_in(&options, &handle(&user), 2, ORIGIN) }))
        .await
        .assert_unprocessable()
        .assert_json_path(
            "errors.credential.0",
            json!("Passkey not recognized. It may have been removed from your account."),
        );

    // The confirmation options are used up.
    app.post("/api/me/passkeys/registration-options")
        .acting_as(&user)
        .json(json!({ "credential": authenticator.sign_in(&options, &handle(&user), 3, ORIGIN) }))
        .await
        .assert_unprocessable()
        .assert_json_path("errors.credential.0", json!("Passkey check timed out. Please try again."));

    Ok(())
}

/// Users with nothing to confirm with get the options without a password; others don't.
#[laravel::test(app = passkey_app)]
async fn get_registration_options_without_a_password(app: Application) -> laravel::Result<()> {
    let mut sso_without_password = create!(User::factory() { sso_provider: Some("Google".to_owned()) }).await?;
    update!(sso_without_password { password: None }).await?;
    let sso_with_password = create!(User::factory() { sso_provider: Some("Google".to_owned()) }).await?;
    let reverse_proxy = create!(User::factory() { sso_provider: Some("Reverse Proxy".to_owned()) }).await?;
    let mut without_password = User::factory().create().await?;
    update!(without_password { password: None }).await?;
    let mut sso_with_passkey = create!(User::factory() { sso_provider: Some("Google".to_owned()) }).await?;
    update!(sso_with_passkey { password: None }).await?;
    create!(Passkey::factory() { user: &sso_with_passkey }).await?;

    for (user, ok) in [
        (&sso_without_password, true),
        (&sso_with_password, false),
        (&reverse_proxy, true),
        (&without_password, true),
        (&sso_with_passkey, false),
    ] {
        let response = app
            .post("/api/me/passkeys/registration-options")
            .acting_as(user)
            .json(json!({}))
            .await;
        assert_eq!(response.status().as_u16(), if ok { 200 } else { 422 }, "{}", user.email);
    }

    Ok(())
}

#[laravel::test(app = passkey_app)]
async fn register_a_passkey_without_registration_options(app: Application) -> laravel::Result<()> {
    let user = create_user().await?;
    let options = json!({ "rp": { "id": "localhost" }, "challenge": "AAAA" });

    app.post("/api/me/passkeys")
        .acting_as(&user)
        .json(json!({ "name": "MacBook", "credential": Authenticator::new(8).register(&options, ORIGIN) }))
        .await
        .assert_unprocessable()
        .assert_json_path("errors.credential.0", json!("Passkey setup timed out. Please try again."));

    Ok(())
}

/// `AllowPasskeysFromRequestOrigin`: a request from another port of the relying party ID's host, or
/// from a subdomain, may use its own origin; `APP_URL`'s origin stays allowed.
#[laravel::test(app = passkey_app)]
async fn register_a_passkey_from_an_address_under_the_relying_party_id(app: Application) -> laravel::Result<()> {
    let user = create_user().await?;

    for (seed, (address, origin)) in [
        ("http://localhost:8001", "http://localhost:8001"),
        ("http://music.localhost", "http://music.localhost"),
        ("http://localhost:8001", ORIGIN),
    ]
    .into_iter()
    .enumerate()
    {
        let options = app
            .post(format!("{address}/api/me/passkeys/registration-options"))
            .acting_as(&user)
            .json(json!({ "password": "secret" }))
            .await
            .json();
        app.post(format!("{address}/api/me/passkeys"))
            .acting_as(&user)
            .json(json!({ "name": "MacBook", "credential": Authenticator::new(20 + seed as u8).register(&options, origin) }))
            .await
            .assert_created();
    }

    Ok(())
}

#[laravel::test(app = passkey_app)]
async fn register_a_passkey_from_a_mismatched_address(app: Application) -> laravel::Result<()> {
    let user = create_user().await?;

    for (address, origin) in [
        ("http://localhost", "http://localhost:8001"),
        ("http://music.localhost", "http://admin.localhost"),
        ("http://localhost:8001", "https://localhost:8001"),
        ("http://example.com", "http://example.com"),
    ] {
        let options = app
            .post("/api/me/passkeys/registration-options")
            .acting_as(&user)
            .json(json!({ "password": "secret" }))
            .await
            .json();
        app.post(format!("{address}/api/me/passkeys"))
            .acting_as(&user)
            .json(json!({ "name": "MacBook", "credential": Authenticator::new(30).register(&options, origin) }))
            .await
            .assert_unprocessable()
            .assert_json_path("errors.credential.0", json!("Passkeys can't be added from this address."));
    }
    assert!(!passkey_service::has_passkeys(&user).await?);

    Ok(())
}

#[laravel::test(app = passkey_app)]
async fn use_a_passkey_from_a_mismatched_address(app: Application) -> laravel::Result<()> {
    let user = create_user().await?;
    let authenticator = Authenticator::new(31);
    register(&app, &user, &authenticator).await;

    let (options, login_token) = login_options(&app).await;
    app.post("/api/me/passkey-login")
        .json(json!({ "login_token": login_token, "credential": authenticator.sign_in(&options, &handle(&user), 1, "http://localhost:8001") }))
        .await
        .assert_unprocessable()
        .assert_json_path("errors.credential.0", json!("Passkeys can't be used from this address."));

    let options = app.get("/api/me/passkeys/confirmation-options").acting_as(&user).await.json();
    app.post("/api/me/passkeys/registration-options")
        .acting_as(&user)
        .json(json!({ "credential": authenticator.sign_in(&options, &handle(&user), 1, "http://localhost:8001") }))
        .await
        .assert_unprocessable()
        .assert_json_path("errors.credential.0", json!("Passkeys can't be used from this address."));

    Ok(())
}

#[laravel::test(app = passkey_app)]
async fn delete_passkeys(app: Application) -> laravel::Result<()> {
    let user = create_user().await?;
    let own = create!(Passkey::factory() { user: &user }).await?;
    let someone_elses = Passkey::factory().create().await?;

    app.delete(format!("/api/me/passkeys/{}", own.id)).acting_as(&user).await.assert_no_content();
    assert!(Passkey::find(own.id).await?.is_none());

    app.delete(format!("/api/me/passkeys/{}", someone_elses.id))
        .acting_as(&user)
        .await
        .assert_forbidden();
    assert!(Passkey::find(someone_elses.id).await?.is_some());

    app.delete("/api/me/passkeys/999999")
        .acting_as(&user)
        .header("Accept", "application/json")
        .await
        .assert_not_found()
        .assert_json_path("message", json!("No query results for model [App\\Models\\Passkey] 999999"));

    Ok(())
}

#[laravel::test(app = demo)]
async fn adding_passkeys_is_disabled_in_demo(app: Application) -> laravel::Result<()> {
    let user = create_user().await?;

    for endpoint in ["/api/me/passkeys/registration-options", "/api/me/passkeys"] {
        app.post(endpoint).acting_as(&user).json(json!({})).await.assert_forbidden();
    }

    Ok(())
}

// ------------------------------------------------------------------ across backends

fn legacy_script() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/passkeys/legacy.php")
}

fn php_json(shared: &SharedDatabase, args: &[&str]) -> Value {
    serde_json::from_str(&shared.php(&legacy_script(), args, "")).unwrap()
}

/// The authenticator's key as a PKCS#8 PEM file, for the PHP authenticator.
fn key_file(authenticator: &Authenticator, name: &str) -> std::path::PathBuf {
    use p256::pkcs8::{EncodePrivateKey, LineEnding};

    let path = std::env::temp_dir().join(format!("{name}-{}.pem", std::process::id()));
    std::fs::write(&path, authenticator.key.to_pkcs8_pem(LineEnding::LF).unwrap().as_bytes()).unwrap();
    path
}

/// A passkey PHP registered signs in through Rust's routes, and the credential Rust then saves
/// (counter, time of use) still signs in on PHP.
#[laravel::test]
async fn rust_signs_in_with_a_passkey_php_registered(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_passkeys_php_registered") else {
        return Ok(());
    };
    let authenticator = Authenticator::new(40);
    let key = key_file(&authenticator, "koel-passkey-php-registered");
    let credential_id = b64u(&authenticator.credential_id);

    let registered = php_json(&shared, &["register", "admin@koel.test", key.to_str().unwrap(), &credential_id]);
    assert_eq!(registered["credential_id"], credential_id.as_str());

    let rust = shared.configure().with_env("APP_URL", ORIGIN).create();
    rust.scope(async || {
        let user = User::first_where(User::email.eq("admin@koel.test")).await?.unwrap();
        assert_eq!(registered["credential"]["userHandle"], handle(&user));

        let (options, login_token) = login_options(&rust).await;
        let response = rust
            .post("/api/me/passkey-login")
            .json(json!({ "login_token": login_token, "credential": authenticator.sign_in(&options, &handle(&user), 1, ORIGIN) }))
            .await;
        response.assert_ok();
        assert!(response.json()["token"].is_string());

        Ok::<_, laravel::Error>(())
    })
    .await?;

    let user_handle = registered["credential"]["userHandle"].as_str().unwrap();
    let php = php_json(&shared, &["login", key.to_str().unwrap(), &credential_id, user_handle]);
    assert_eq!((&php["status"], &php["signed_in"]), (&json!(200), &json!(true)), "{php}");
    std::fs::remove_file(key).ok();

    Ok(())
}

/// A passkey Rust registered signs in on PHP's routes.
#[laravel::test]
async fn php_signs_in_with_a_passkey_rust_registered(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_passkeys_rust_registered") else {
        return Ok(());
    };
    let authenticator = Authenticator::new(41);
    let key = key_file(&authenticator, "koel-passkey-rust-registered");

    let user_handle = shared
        .configure()
        .with_env("APP_URL", ORIGIN)
        .create()
        .scope(async || {
            let user = User::first_where(User::email.eq("admin@koel.test")).await?.unwrap();
            let options = passkey_service::generate_registration_options(&user).await?;
            let credential = Credential::from_json(&authenticator.register(&options, ORIGIN)).unwrap();
            passkey_service::register_passkey(&user, "Rust key", &credential, &[ORIGIN.to_owned()]).await?;

            Ok::<_, laravel::Error>(handle(&user))
        })
        .await?;

    let php = php_json(&shared, &["login", key.to_str().unwrap(), &b64u(&authenticator.credential_id), &user_handle]);
    assert_eq!((&php["status"], &php["signed_in"]), (&json!(200), &json!(true)), "{php}");
    std::fs::remove_file(key).ok();

    Ok(())
}
