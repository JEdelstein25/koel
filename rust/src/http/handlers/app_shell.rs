//! The pages that boot the Vue app and their web app manifests: `IndexController` (`GET /`),
//! `GET remote`, `AppManifestController` and `RemoteManifestController`, rendering
//! resources/views/{base,index,remote}.blade.php as the views of the same names.
//!
//! The pages are Blade's output byte for byte: every value goes into the views as markup escaped
//! the way Blade's `{{ }}` (`e()`) and `@json` escape it, because Laravel Rust's escaping differs.

use laravel::http::{Request, Response, header};
use laravel::prelude::*;
use laravel::view::Html;
use serde_json::{Value, json};

use crate::config::broadcasting::ClientBroadcasting;
use crate::config::koel::{Koel, ProxyAuth};
use crate::config::services::{Gravatar, OpenIdConnectSso};
use crate::helpers::{base_url, blade_json, collect_accepted_audio_extensions, mailer_configured, php, static_url};
use crate::http::errors::html_escape as e;
use crate::http::vite;
use crate::services::{
    authentication_service, build_identifier, license, proxy_auth_service, pwa_manifest_service, setting_service,
    socialite,
};
use crate::values::Branding;

/// What the index page hands the Vue app after its globals: exactly one of index.blade.php's
/// `demo_account`, `auth_token` or `two_factor_login_token`, or nothing.
pub enum IndexGlobal {
    None,
    /// The demo session's account (`session('demo_account')`).
    DemoAccount(Value),
    /// A login token pair (`AuthenticationService::logUserIn()->toArray()`).
    AuthToken(Value),
    /// A two-factor challenge's login token.
    TwoFactorLoginToken(Value),
}

/// `GET /` outside demo mode (`IndexController`, `#[DisabledInDemo]`): the app, with the token
/// pair of the user a trusted reverse proxy signed in when Plus and proxy auth are on. In demo
/// mode, `demo::index` answers instead.
pub async fn index(request: Request) -> laravel::Result<Response> {
    let config = laravel::config();
    // The proxy auth service doesn't check the edition itself, so Community never reaches it.
    let mut token = IndexGlobal::None;
    if license::is_plus().await?
        && config.section::<ProxyAuth>().enabled
        && let Some(user) = proxy_auth_service::try_get_proxy_authenticated_user_from_request(&request).await
    {
        // `logUserIn`, without the two-factor challenge; a user pending deletion is PHP's
        // `AuthenticationException`.
        let tokens = authentication_service::log_user_in(&user).await?;
        token = IndexGlobal::AuthToken(serde_json::to_value(tokens)?);
    }

    render_index(token).await
}

/// PHP's fallback route (routes/web.base.php), for a `GET` of a path no route serves
/// (`proxy::php_unless_fallback` sends the others to PHP): with clean URLs, the app, as `GET /`
/// renders it (the demo index in demo mode); otherwise `abort(404)`.
pub async fn fallback(request: Request) -> laravel::Result<Response> {
    let config = laravel::config();
    let koel = config.section::<Koel>();

    if !koel.clean_urls_enabled {
        crate::http::errors::abort(&request, 404)
    } else if koel.demo {
        super::demo::index(request).await
    } else {
        index(request).await
    }
}

/// Renders index.blade.php with one of its optional globals, for `GET /` and the routes that
/// render the same view (the demo index, a sign-in that ends on the app).
pub async fn render_index(global: IndexGlobal) -> laravel::Result<Response> {
    let branding = setting_service::koel_branding().await?;
    let extra_globals = json!({
        "mailer_configured": mailer_configured(),
        "sso_providers": socialite::collect_sso_providers().await?,
        "sso_oidc_label": laravel::config().section::<OpenIdConnectSso>().button_label,
        "accepted_audio_extensions": collect_accepted_audio_extensions(),
    });
    let session_global = match global {
        IndexGlobal::None => String::new(),
        IndexGlobal::DemoAccount(account) => script_line("demo_account", &account),
        IndexGlobal::AuthToken(token) => script_line("auth_token", &token),
        IndexGlobal::TwoFactorLoginToken(token) => script_line("two_factor_login_token", &token),
    };

    let title = branding.name.clone();
    page(
        "index",
        branding,
        &title,
        &crate::http::url("/manifest.json"),
        vite::tags(&["resources/assets/js/app.ts"]).await?,
    )
    .await
    .map(|view| {
        view.with_html("extra_globals", Html::raw(blade_json(&extra_globals)))
            .with_html("session_global", Html::raw(session_global))
    })
    .and_then(html)
}

/// `GET remote`: the remote controller.
pub async fn remote() -> laravel::Result<Response> {
    let branding = setting_service::koel_branding().await?;
    let title = format!("{} - Remote Controller", branding.name);

    let view = page(
        "remote",
        branding,
        &title,
        &crate::http::url("/manifest-remote.json"),
        vite::tags(&["resources/assets/js/remote/app.ts"]).await?,
    )
    .await?;

    html(view)
}

/// `GET manifest.json`. A customized static `public/manifest.json`, which older koel versions
/// shipped, is served by the web server in front of PHP, so it goes to PHP.
pub async fn app_manifest(request: Request) -> laravel::Result<Response> {
    if crate::helpers::public_path().join("manifest.json").is_file() {
        return Ok(crate::http::proxy::proxy(request.into_http()).await);
    }

    manifest(pwa_manifest_service::get_app_manifest().await?)
}

/// `GET manifest-remote.json`, like [`app_manifest`].
pub async fn remote_manifest(request: Request) -> laravel::Result<Response> {
    if crate::helpers::public_path().join("manifest-remote.json").is_file() {
        return Ok(crate::http::proxy::proxy(request.into_http()).await);
    }

    manifest(pwa_manifest_service::get_remote_manifest().await?)
}

fn manifest(manifest: Value) -> laravel::Result<Response> {
    Ok(Response::new((
        [(header::CONTENT_TYPE, "application/manifest+json")],
        crate::helpers::json_encode(&manifest),
    )))
}

/// base.blade.php's values for a page with that title, manifest and Vite tags.
async fn page(
    name: &str,
    branding: Branding,
    title: &str,
    manifest: &str,
    vite: String,
) -> laravel::Result<laravel::view::View> {
    let logo = branding.logo.clone();
    let icon = logo.clone().unwrap_or_else(|| static_url(Some("img/icon.png")));
    let favicon = logo.unwrap_or_else(|| static_url(Some("img/favicon.ico")));
    let globals = koel_globals(serde_json::to_value(&branding)?).await;

    let markup = |text: &str| Html::raw(e(text));

    Ok(view(name, ())
        .with_html("title", markup(title))
        .with_html("layer_order_css", markup(&static_url(Some("css/layer-order.css"))))
        .with_html("manifest", markup(manifest))
        .with_html("browserconfig", markup(&static_url(Some("browserconfig.xml"))))
        .with_html("favicon", markup(&favicon))
        .with_html("icon", markup(&icon))
        .with_html("koel_globals", Html::raw(blade_json(&globals)))
        .with_html("vite", Html::raw(vite)))
}

/// base.blade.php's `window.KOEL`.
async fn koel_globals(branding: Value) -> Value {
    let config = laravel::config();
    let koel = config.section::<Koel>();
    let broadcasting = config.section::<ClientBroadcasting>();
    let gravatar = config.section::<Gravatar>();

    let reverb = if config.broadcasting.default == "reverb" {
        json!({
            "app_key": broadcasting.reverb_key,
            "host": broadcasting.reverb_host,
            "port": php::intval(&broadcasting.reverb_port),
            "tls": broadcasting.reverb_scheme == "https",
        })
    } else {
        Value::Null
    };

    json!({
        "base_url": base_url(),
        "build": build_identifier::koel_build_id().await,
        "clean_urls": koel.clean_urls_enabled,
        "is_demo": koel.demo,
        "pusher": {
            "app_key": broadcasting.pusher_key,
            "app_cluster": broadcasting.pusher_cluster,
        },
        "reverb": reverb,
        "branding": branding,
        "gravatar": {
            "url": gravatar.url,
            "default": gravatar.default,
        },
    })
}

/// One of index.blade.php's `@if` branches: the assignment, then the next directive's indentation.
fn script_line(key: &str, value: &Value) -> String {
    format!("            window.KOEL.{key} = {};\n        ", blade_json(value))
}

fn html(view: laravel::view::View) -> laravel::Result<Response> {
    Ok(Response::new((
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        view.render()?.into_string(),
    )))
}
