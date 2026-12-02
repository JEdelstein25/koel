//! Passkeys: signing in with one (`Passkey\LoginOptionsController`, `Passkey\LoginController`)
//! and managing the user's own (`ConfirmationOptionsController`, `RegistrationOptionsController`,
//! `PasskeyController`), all behind `AllowPasskeysFromRequestOrigin`
//! ([`passkey_service::allowed_origins`]).
//!
//! Each ceremony's options wait in the Rust cache, so every route of a flow is served here. Their
//! form requests validate before the controllers run, so each handler checks its input the way
//! PHP's rules do, after `TrimStrings` and `ConvertEmptyStringsToNull`.

use laravel::db::col;
use laravel::http::{NoContent, Request, Response, StatusCode};
use laravel::prelude::*;
use laravel::validation::InvalidInput;
use serde_json::{Map, Value, json};

use crate::http::errors::route_model_not_found;
use crate::http::resources::serialize_date;
use crate::http::{normalize_input, php_json, php_query};
use crate::models::{Passkey, User};
use crate::policies::PasskeyPolicy;
use crate::services::webauthn::Credential;
use crate::services::{authentication_service as auth, passkey_service};

/// `GET api/me/passkey-login-options`: options to sign in with any passkey, and their login token.
pub async fn login_options() -> laravel::Result<Response> {
    Ok(php_json(&passkey_service::generate_login_options().await?))
}

/// `POST api/me/passkey-login`: a composite token for a passkey's assertion. Two-factor doesn't
/// apply: a passkey is already a second factor.
pub async fn login(request: Request) -> laravel::Result<Response> {
    let input = all_input(&request)?;
    let (login_token, credential) = (field(&input, "login_token"), field(&input, "credential"));

    let mut errors = InvalidInput::new();
    check_rules(
        &mut errors,
        "login_token",
        "login token",
        login_token.as_ref(),
        &[Rule::Required, Rule::String],
    );
    check_credential_rules(&mut errors, credential.as_ref());
    if !errors.is_empty() {
        return Err(errors.into());
    }
    let credential = read_credential(credential.as_ref())?;
    let login_token = login_token.as_ref().and_then(Value::as_str).unwrap_or_default();

    let origins = passkey_service::allowed_origins(&request);
    let Some(user) = passkey_service::verify_login(login_token, &credential, &origins).await? else {
        laravel::abort!(401, "Invalid credentials");
    };

    Ok(php_json(&json!(auth::log_user_in(&user).await?)))
}

/// `GET api/me/passkeys`: the user's passkeys.
pub async fn index(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    let passkeys: Vec<Value> = passkey_service::passkeys_of(&user)
        .await?
        .iter()
        .map(resource)
        .collect();

    Ok(php_json(&passkeys.into()))
}

/// `GET api/me/passkeys/confirmation-options`: options for the user to confirm who they are with
/// one of their passkeys before adding another.
pub async fn confirmation_options(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    Ok(php_json(&passkey_service::generate_confirmation_options(&user).await?))
}

/// `POST api/me/passkeys/registration-options` (`#[DisabledInDemo]`): once the user confirms who
/// they are with a passkey, or else their password and two-factor code, the options to register a
/// new passkey.
pub async fn registration_options(
    Authenticated(mut user): Authenticated<User>,
    request: Request,
) -> laravel::Result<Response> {
    let input = all_input(&request)?;
    let mut errors = InvalidInput::new();

    if input.contains_key("credential") {
        let credential = field(&input, "credential");
        check_credential_rules(&mut errors, credential.as_ref());
        if !errors.is_empty() {
            return Err(errors.into());
        }
        let credential = read_credential(credential.as_ref())?;

        let origins = passkey_service::allowed_origins(&request);
        passkey_service::confirm_identity_with_passkey(&user, &credential, &origins).await?;
    } else {
        // `TrimStrings` leaves the password alone; `ConvertEmptyStringsToNull` doesn't.
        let password = input
            .get("password")
            .filter(|password| password.as_str() != Some(""))
            .cloned();
        let code = field(&input, "code");
        check_rules(&mut errors, "password", "password", password.as_ref(), &[Rule::String]);
        check_rules(&mut errors, "code", "code", code.as_ref(), &[Rule::String]);
        if !errors.is_empty() {
            return Err(errors.into());
        }

        passkey_service::confirm_identity_with_password(
            &mut user,
            password.as_ref().and_then(Value::as_str),
            code.as_ref().and_then(Value::as_str),
        )
        .await?;
    }

    Ok(php_json(&passkey_service::generate_registration_options(&user).await?))
}

/// `POST api/me/passkeys` (`#[DisabledInDemo]`): registers the credential the browser made from
/// the registration options (201).
pub async fn store(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let input = all_input(&request)?;
    let (name, credential) = (field(&input, "name"), field(&input, "credential"));

    let mut errors = InvalidInput::new();
    check_rules(
        &mut errors,
        "name",
        "name",
        name.as_ref(),
        &[Rule::Required, Rule::String, Rule::Max(255)],
    );
    check_credential_rules(&mut errors, credential.as_ref());
    if !errors.is_empty() {
        return Err(errors.into());
    }
    let credential = read_credential(credential.as_ref())?;
    let name = name.as_ref().and_then(Value::as_str).unwrap_or_default();

    let origins = passkey_service::allowed_origins(&request);
    let passkey = passkey_service::register_passkey(&user, name, &credential, &origins).await?;

    Ok(php_json(&resource(&passkey)).with_status(StatusCode::CREATED))
}

/// `DELETE api/me/passkeys/{passkey}`: the passkey's owner deletes it.
pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    // Route model binding compares the id as text, so each engine answers as it does for PHP: MariaDB
    // reads `1abc` as 1, SQLite matches nothing, and PostgreSQL refuses to compare (a 500).
    let passkey = match id.parse::<i64>() {
        Ok(key) => Passkey::find(key).await?,
        Err(_) => Passkey::query().filter(col("id").eq(id.as_str())).first().await?,
    };
    let Some(passkey) = passkey else {
        return route_model_not_found(&request, "Passkey", &id);
    };
    user.authorize(PasskeyPolicy::delete, &passkey).await?;

    passkey_service::delete_passkey(passkey).await?;

    Ok(NoContent.into_response())
}

/// `$request->all()`: the body's fields, then the query string's for the keys the body doesn't have.
fn all_input(request: &Request) -> laravel::Result<Map<String, Value>> {
    let mut input: Map<String, Value> = request.parse()?;
    for (key, value) in php_query(request) {
        input.entry(key).or_insert(value);
    }

    Ok(input)
}

/// A field after `TrimStrings` and `ConvertEmptyStringsToNull`.
fn field(input: &Map<String, Value>, key: &str) -> Option<Value> {
    normalize_input(input.get(key).cloned())
}

/// `PasskeyResource`.
fn resource(passkey: &Passkey) -> Value {
    json!({
        "type": "passkeys",
        "id": passkey.id,
        "name": passkey.name,
        "authenticator": passkey.authenticator(),
        "last_used_at": serialize_date(passkey.last_used_at),
        "created_at": serialize_date(passkey.created),
    })
}

/// `CarriesPasskeyCredential::credential()`: the credential, or a 422 when laravel/passkeys can't
/// read it.
fn read_credential(credential: Option<&Value>) -> laravel::Result<Credential> {
    credential
        .and_then(|credential| Credential::from_json(credential).ok())
        .ok_or_else(|| passkey_service::invalid_passkey("Invalid passkey credential."))
}

/// The validation rules these form requests use.
enum Rule {
    Required,
    String,
    Array,
    PublicKey,
    Max(usize),
}

/// `CarriesPasskeyCredential::credentialRules()`. Nested fields of a credential that isn't an
/// object are missing.
fn check_credential_rules(errors: &mut InvalidInput, credential: Option<&Value>) {
    let field = |key: &str| credential.and_then(Value::as_object).and_then(|fields| fields.get(key));

    check_rules(
        errors,
        "credential",
        "credential",
        credential,
        &[Rule::Required, Rule::Array],
    );
    check_rules(
        errors,
        "credential.id",
        "credential.id",
        field("id"),
        &[Rule::Required, Rule::String],
    );
    check_rules(
        errors,
        "credential.rawId",
        "credential.raw id",
        field("rawId"),
        &[Rule::Required, Rule::String],
    );
    check_rules(
        errors,
        "credential.type",
        "credential.type",
        field("type"),
        &[Rule::Required, Rule::String, Rule::PublicKey],
    );
    check_rules(
        errors,
        "credential.response",
        "credential.response",
        field("response"),
        &[Rule::Required, Rule::Array],
    );
}

/// Adds the message of each rule the value fails, stopping at a failed `required` as Laravel
/// stops at a failed implicit rule. Other rules skip a missing or null value.
fn check_rules(errors: &mut InvalidInput, key: &str, attribute: &str, value: Option<&Value>, rules: &[Rule]) {
    let filled = match value {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !text.trim().is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(fields)) => !fields.is_empty(),
        Some(_) => true,
    };
    let Some(value) = value.filter(|value| !value.is_null()) else {
        if matches!(rules.first(), Some(Rule::Required)) {
            errors.add(key, format!("The {attribute} field is required."));
        }
        return;
    };

    for rule in rules {
        let message = match rule {
            Rule::Required if !filled => {
                errors.add(key, format!("The {attribute} field is required."));
                return;
            }
            Rule::String if !value.is_string() => format!("The {attribute} must be a string."),
            Rule::Array if !(value.is_array() || value.is_object()) => format!("The {attribute} must be an array."),
            Rule::PublicKey if value.as_str() != Some("public-key") => format!("The selected {attribute} is invalid."),
            Rule::Max(max) if value.as_str().is_some_and(|text| text.chars().count() > *max) => {
                format!("The {attribute} may not be greater than {max} characters.")
            }
            _ => continue,
        };
        errors.add(key, message);
    }
}
