//! Port of app/Services/Auth/PasskeyService.php and the laravel/passkeys 0.2 actions it calls
//! (`GenerateRegistrationOptions`, `GenerateVerificationOptions`, `StorePasskey`, `VerifyPasskey`,
//! `DeletePasskey`), on [`webauthn`](super::webauthn).
//!
//! The options of each ceremony wait in the Rust cache for five minutes, as PHP's wait in its own:
//! a ceremony started on one backend finishes only there, so the routes of each flow move together.
//! The stored credential is laravel/passkeys' `CredentialRecord` JSON, so a passkey registered on
//! either backend signs in on both.

use hmac::{Hmac, KeyInit, Mac};
use laravel::cache;
use laravel::db::{self, col};
use laravel::hash;
use laravel::http::Request;
use laravel::model::{create, update};
use laravel::time::SignedDuration;
use laravel::validation::InvalidInput;
use serde_json::{Value, json};
use sha2::Sha256;

use crate::config::koel::Koel;
use crate::helpers::php;
use crate::models::{Passkey, User, now};
use crate::services::two_factor_authenticator;
use crate::services::webauthn::{
    self, CreationOptions, Credential, Origin, RequestOptions, Response, UserEntity, VerificationError,
};

/// How long a ceremony's options stay usable (PHP: `CEREMONY_TTL_SECONDS`).
const CEREMONY_TTL: SignedDuration = SignedDuration::from_secs(300);

/// `passkeys.timeout`, in milliseconds.
const TIMEOUT: u64 = 60_000;

const PASSKEY_USE_REJECTED_MESSAGE: &str = "Passkeys can't be used from this address.";

/// `passkeys.relying_party_id`: the host of `APP_URL`.
pub fn relying_party_id() -> String {
    Origin::parse(&laravel::config().app.url)
        .and_then(|origin| origin.host)
        .unwrap_or_default()
}

/// `Passkeys::allowedOrigins()` for this request: `APP_URL`, and with
/// `AllowPasskeysFromRequestOrigin`, the request's own origin when its host is the relying party
/// ID or under it.
pub fn allowed_origins(request: &Request) -> Vec<String> {
    let mut origins = vec![laravel::config().app.url.clone()];
    let host = request.host();
    let rp_id = relying_party_id();

    if host == rp_id || host.ends_with(&format!(".{rp_id}")) {
        // Symfony's `getSchemeAndHttpHost()`: the default port left out.
        origins.push(Origin::parse(&request.origin()).map_or_else(String::new, |origin| origin.without_default_port()));
    }

    origins.retain(|origin| !origin.is_empty());
    origins
}

/// `PasskeyAuthenticatable::getPasskeyUserHandle`: HMAC-SHA256 of `users|<id>`, keyed with
/// `PASSKEYS_USER_HANDLE_SECRET` or else `APP_KEY` as written.
pub fn user_handle(user: &User) -> Vec<u8> {
    let secret = laravel::config()
        .section::<Koel>()
        .passkeys_user_handle_secret
        .clone()
        .unwrap_or_else(|| laravel::config().app.key.clone().unwrap_or_default());
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC takes a key of any length");
    mac.update(format!("users|{}", user.id).as_bytes());

    mac.finalize().into_bytes().to_vec()
}

/// The user's passkeys, oldest first.
pub async fn passkeys_of(user: &User) -> laravel::Result<Vec<Passkey>> {
    Passkey::query()
        .filter(Passkey::user_id.eq(user.id))
        .order_by(Passkey::id)
        .get()
        .await
}

/// `hasPasskeysEnabled`.
pub async fn has_passkeys(user: &User) -> laravel::Result<bool> {
    Passkey::query().filter(Passkey::user_id.eq(user.id)).exists().await
}

/// The credential IDs of the user's passkeys, for `allowCredentials` and `excludeCredentials`.
async fn credential_ids(user: &User) -> laravel::Result<Vec<Vec<u8>>> {
    passkeys_of(user)
        .await?
        .iter()
        .map(|passkey| {
            webauthn::b64u_decode(&passkey.credential_id)
                .ok_or_else(|| laravel::Error::msg("a passkey's credential ID isn't base64url"))
        })
        .collect()
}

/// `GenerateVerificationOptions`: for a user, their passkeys are the allowed credentials;
/// without one, any discoverable credential is.
async fn verification_options(user: Option<&User>) -> laravel::Result<RequestOptions> {
    Ok(RequestOptions {
        challenge: webauthn::challenge(),
        timeout: TIMEOUT,
        rp_id: relying_party_id(),
        allow_credentials: match user {
            Some(user) => credential_ids(user).await?,
            None => vec![],
        },
    })
}

/// The options to sign in with any passkey, and the login token that finds them again.
pub async fn generate_login_options() -> laravel::Result<Value> {
    let options = verification_options(None).await?;
    let login_token = laravel::str::random(32);
    cache::put(&login_options_key(&login_token), &options, CEREMONY_TTL).await?;

    Ok(json!({ "options": options.to_browser(), "login_token": login_token }))
}

/// The user a passkey signs in, or `None` when the login token is unknown or used up (PHP's
/// `InvalidLoginTokenException`). A passkey that doesn't verify is a 422 on `credential`.
pub async fn verify_login(
    login_token: &str,
    credential: &Credential,
    origins: &[String],
) -> laravel::Result<Option<User>> {
    let Some(options) = cache::pull::<RequestOptions>(&login_options_key(login_token)).await? else {
        return Ok(None);
    };
    ensure_origin_is_allowed(credential, origins, PASSKEY_USE_REJECTED_MESSAGE)?;

    let passkey = verify_passkey(credential, &options, origins, None).await?;
    let Some(user) = User::find(passkey.user_id).await? else {
        laravel::abort!(
            404,
            "No query results for model [App\\Models\\User] {}",
            passkey.user_id
        );
    };

    Ok(Some(user))
}

/// The options for the user to confirm who they are with one of their passkeys.
pub async fn generate_confirmation_options(user: &User) -> laravel::Result<Value> {
    let options = verification_options(Some(user)).await?;
    cache::put(&confirmation_options_key(user), &options, CEREMONY_TTL).await?;

    Ok(options.to_browser())
}

/// Checks that one of the user's passkeys signed the confirmation options.
pub async fn confirm_identity_with_passkey(
    user: &User,
    credential: &Credential,
    origins: &[String],
) -> laravel::Result<()> {
    let Some(options) = cache::pull::<RequestOptions>(&confirmation_options_key(user)).await? else {
        return Err(invalid_passkey("Passkey check timed out. Please try again."));
    };
    ensure_origin_is_allowed(credential, origins, PASSKEY_USE_REJECTED_MESSAGE)?;

    verify_passkey(credential, &options, origins, Some(user))
        .await
        .map(drop)
}

/// Checks the user's password, and their two-factor code when two-factor is on. A user with
/// nothing to confirm with (a reverse-proxy user or one without a password, and no passkeys)
/// passes.
pub async fn confirm_identity_with_password(
    user: &mut User,
    password: Option<&str>,
    two_factor_code: Option<&str>,
) -> laravel::Result<()> {
    let has_password = user.password.as_ref().is_some_and(|hash| !hash.as_ref().is_empty());
    if (user.sso_provider.as_deref() == Some("Reverse Proxy") || !has_password) && !has_passkeys(user).await? {
        return Ok(());
    }

    let password_matches = match (password.filter(|password| php::truthy(password)), &user.password) {
        (Some(password), Some(hash)) if has_password => hash::check(password, hash).await,
        _ => false,
    };
    if !password_matches {
        return Err(invalid("password", "Wrong password."));
    }

    if user.has_two_factor_enabled() {
        let verified = match two_factor_code.filter(|code| php::truthy(code)) {
            Some(code) => two_factor_authenticator::verify(user, code).await?,
            None => false,
        };
        if !verified {
            return Err(invalid("code", "Wrong two-factor code."));
        }
    }

    Ok(())
}

/// `GenerateRegistrationOptions` for the user, kept for [`register_passkey`].
pub async fn generate_registration_options(user: &User) -> laravel::Result<Value> {
    let options = CreationOptions {
        challenge: webauthn::challenge(),
        timeout: TIMEOUT,
        rp_id: relying_party_id(),
        user: UserEntity {
            id: user_handle(user),
            name: user.email.clone(),
            display_name: user.name.clone(),
        },
        exclude_credentials: credential_ids(user).await?,
    };
    cache::put(&registration_options_key(user), &options, CEREMONY_TTL).await?;

    Ok(options.to_browser())
}

/// Registers the credential as a passkey of the user (`StorePasskey`).
pub async fn register_passkey(
    user: &User,
    name: &str,
    credential: &Credential,
    origins: &[String],
) -> laravel::Result<Passkey> {
    let Some(options) = cache::pull::<CreationOptions>(&registration_options_key(user)).await? else {
        return Err(invalid_passkey("Passkey setup timed out. Please try again."));
    };
    ensure_origin_is_allowed(credential, origins, "Passkeys can't be added from this address.")?;

    let Response::Attestation(response) = &credential.response else {
        return Err(invalid_passkey("Unable to register passkey. Please try again."));
    };
    let record = webauthn::check_attestation(response, &options, origins)
        .map_err(|error| rejection(error, "Unable to register this passkey."))?;

    let credential_id = webauthn::b64u(&record.id);
    if Passkey::query()
        .filter(Passkey::credential_id.eq(credential_id.as_str()))
        .exists()
        .await?
    {
        return Err(invalid_passkey("Unable to register this passkey."));
    }

    create!(Passkey {
        user_id: user.id,
        name: name,
        credential_id: credential_id,
        credential: record.to_json(),
        ..
    })
    .await
}

/// `DeletePasskey`.
pub async fn delete_passkey(passkey: Passkey) -> laravel::Result<()> {
    passkey.delete().await
}

/// `VerifyPasskey`: finds the credential's passkey (one of `owner`'s, when given), runs the
/// request ceremony and saves the updated counter and the time of use, with the row locked.
async fn verify_passkey(
    credential: &Credential,
    options: &RequestOptions,
    origins: &[String],
    owner: Option<&User>,
) -> laravel::Result<Passkey> {
    let Response::Assertion(response) = &credential.response else {
        return Err(invalid_passkey("Unable to verify passkey. Please try again."));
    };
    let credential_id = webauthn::b64u(&credential.raw_id);
    let not_recognized = || invalid_passkey("Passkey not recognized. It may have been removed from your account.");

    db::transaction(async |_| {
        let id: Option<i64> = db::table("passkeys")
            .filter(col("credential_id").eq(credential_id.as_str()))
            .lock_for_update()
            .value("id")
            .await?;
        let Some(mut passkey) = (match id {
            Some(id) => Passkey::find(id).await?,
            None => None,
        }) else {
            return Err(not_recognized());
        };
        if owner.is_some_and(|owner| owner.id != passkey.user_id) {
            return Err(not_recognized());
        }

        let mut record = webauthn::CredentialRecord::from_json(&passkey.credential)?;
        webauthn::check_assertion(&mut record, response, options, origins)
            .map_err(|error| rejection(error, "Unable to verify this passkey."))?;

        update!(passkey {
            credential: record.to_json(),
            last_used_at: Some(now()),
        })
        .await?;

        Ok(passkey)
    })
    .await
}

/// koel's own check, before laravel/passkeys': the origin the browser reports is one of the
/// allowed origins, compared by scheme, host and port.
fn ensure_origin_is_allowed(credential: &Credential, origins: &[String], rejection: &str) -> laravel::Result<()> {
    let origin_of = |url: &str| Origin::parse(url).unwrap_or_default().with_port();
    let origin = origin_of(&credential.client_data().origin);

    if origins.iter().any(|allowed| origin_of(allowed) == origin) {
        Ok(())
    } else {
        Err(invalid_passkey(rejection))
    }
}

/// koel's `catch (WebauthnException)`: a failed check is `message` on `credential`, and any other
/// exception goes through as a 500.
fn rejection(error: VerificationError, message: &str) -> laravel::Error {
    match error {
        VerificationError::Ceremony(_) => invalid_passkey(message),
        VerificationError::Unexpected(reason) => laravel::Error::msg(reason),
    }
}

/// `InvalidPasskeyException`: a validation error on `credential`.
pub fn invalid_passkey(message: &str) -> laravel::Error {
    invalid("credential", message)
}

fn invalid(field: &str, message: &str) -> laravel::Error {
    let mut errors = InvalidInput::new();
    errors.add(field, message);
    errors.into()
}

fn login_options_key(login_token: &str) -> String {
    format!("koel.passkey-login-options.{login_token}")
}

fn confirmation_options_key(user: &User) -> String {
    format!("koel.passkey-confirmation-options.{}", user.id)
}

fn registration_options_key(user: &User) -> String {
    format!("koel.passkey-registration-options.{}", user.id)
}
