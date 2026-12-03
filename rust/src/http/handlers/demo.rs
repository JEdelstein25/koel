//! Demo mode's own routes: `Demo\NewSessionController` (`GET demo/new-session`),
//! `Demo\IndexController` (`GET /` when koel runs as the demo) and `FetchDemoCreditsController`
//! (`GET api/demo/credits`).
//!
//! The new session flashes the demo account to the session and the index reads it, so both run
//! `StartSession` on Rust's own session cookie (`config::session`), not PHP's.

use laravel::http::{Request, Response};
use laravel::prelude::*;
use serde_json::{Map, Value, json};

use super::app_shell::{IndexGlobal, render_index};
use crate::http::auth;
use crate::models::{Role, User};
use crate::repositories::users;
use crate::services::user_service::{self, UserCreateData};
use crate::services::{crawler_detect, organization_service};

/// The session key the new session flashes and the demo index reads.
const DEMO_ACCOUNT: &str = "demo_account";

/// `GET demo/new-session` (`#[RequiresDemo]`, `throttle:10,1`): finds or creates the demo user of
/// this client, `demo@koel.dev` for crawlers, flashes its credentials and sends the browser home.
pub async fn new_session(request: Request) -> laravel::Result<Response> {
    let email = if crawler_detect::is_request_crawler(&request) {
        "demo@koel.dev".to_owned()
    } else {
        demo_email(&crate::http::client_ip::php_client_ip(&request))
    };

    let user = match users::find_one_by_email(&email).await? {
        Some(user) => user,
        None => {
            // `getCurrentOrganization()`: the bearer token's user's (Sanctum's guard, whatever the
            // token's abilities), else the default one.
            let current = auth::token_user(&request, false).await?.map(|found| found.user);
            user_service::create_user(
                UserCreateData {
                    name: "Koel".into(),
                    email,
                    password: Some(User::DEMO_PASSWORD.into()),
                    role: Role::User,
                },
                organization_service::current_organization(current.as_ref()).await?,
            )
            .await?
        }
    };

    request.session()?.flash(
        DEMO_ACCOUNT,
        json!({ "email": user.email, "password": User::DEMO_PASSWORD }),
    );

    Ok(Redirect::to(crate::http::url("/")).into_response())
}

/// The first 8 hex digits of `sha1(APP_KEY . ip)` at the demo domain.
fn demo_email(ip: &str) -> String {
    use sha1::{Digest, Sha1};

    let key = laravel::config().app.key.clone().unwrap_or_default();
    let digest = Sha1::digest(format!("{key}{ip}").as_bytes());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();

    format!("{}@{}", &hex[..8], User::DEMO_USER_DOMAIN)
}

/// `GET /` in demo mode (`#[RequiresDemo]`): the app with the flashed demo account, or a new
/// session when there is none.
pub async fn index(request: Request) -> laravel::Result<Response> {
    // `session()->has()`: present and not null.
    match request
        .session()?
        .get::<Value>(DEMO_ACCOUNT)
        .filter(|account| !account.is_null())
    {
        Some(account) => render_index(IndexGlobal::DemoAccount(account)).await,
        None => Ok(Redirect::to(crate::http::url("/demo/new-session")).into_response()),
    }
}

/// `GET api/demo/credits`: resources/demo-credits.json as PHP decodes and re-encodes it, or `[]`
/// when the file can't be read.
pub async fn credits() -> Response {
    let Ok(contents) = std::fs::read(crate::helpers::resource_path("demo-credits.json")) else {
        return crate::http::php_json(&json!([]));
    };

    // `json_decode()` gives null for anything that isn't JSON, which `response()->json()` sends as
    // `{}`.
    let decoded = serde_json::from_slice::<Value>(&contents)
        .ok()
        .filter(|value| !value.is_null())
        .map_or_else(|| Value::Object(Map::new()), php_array);

    crate::http::php_json(&decoded)
}

/// `json_decode($json, true)` then `json_encode()`: objects become PHP arrays, so an empty one or
/// one keyed 0, 1, 2… in order goes out as a list.
fn php_array(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let is_list = map.keys().enumerate().all(|(index, key)| *key == index.to_string());
            if is_list {
                Value::Array(map.into_iter().map(|(_, value)| php_array(value)).collect())
            } else {
                Value::Object(map.into_iter().map(|(key, value)| (key, php_array(value))).collect())
            }
        }
        Value::Array(items) => Value::Array(items.into_iter().map(php_array).collect()),
        other => other,
    }
}
