//! Reverse-proxy header auth (`app::services::proxy_auth_service`): the service-level cases of
//! tests/Feature/KoelPlus/ProxyAuthTest.php (the index page that issues the token is section #10's)
//! and the SSO creation path of tests/Integration/KoelPlus/Services/UserServiceTest.php that it
//! takes. Where PHP is present, identifiers become the emails PHP's `SsoUser` makes of them.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use app::enums::Edition;
use app::models::{Role, User};
use app::services::license::LicenseStatus;
use app::services::proxy_auth_service::try_get_proxy_authenticated_user_from_request;
use axum::extract::ConnectInfo;
use laravel::http::Request;
use laravel::model::update;
use laravel::testing::prelude::*;

fn proxy_auth(envs: &[(&'static str, &'static str)]) -> Application {
    let app = app::testing::configure()
        .with_envs([
            ("PROXY_AUTH_ENABLED", "true"),
            ("PROXY_AUTH_ALLOW_LIST", "192.168.1.0/24"),
            ("PROXY_AUTH_USER_HEADER", "remote-user"),
            ("PROXY_AUTH_PREFERRED_NAME_HEADER", "remote-preferred-name"),
        ])
        .with_envs(envs.iter().copied())
        .create();
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    app
}

fn plus() -> Application {
    proxy_auth(&[])
}

fn ipv6_allow_list() -> Application {
    proxy_auth(&[("PROXY_AUTH_ALLOW_LIST", " 10.0.0.1 , fd00:1234::/32")])
}

fn empty_allow_list() -> Application {
    proxy_auth(&[("PROXY_AUTH_ALLOW_LIST", "")])
}

/// Community refuses the manager role, so creating the user fails.
fn manager_by_default() -> Application {
    let app = proxy_auth(&[("SSO_DEFAULT_ROLE", "manager")]);
    app.swap_as(Arc::new(Edition::Community) as Arc<dyn LicenseStatus>);
    app
}

fn request(remote_addr: &str, headers: &[(&str, &str)]) -> Request {
    let mut builder = axum::http::Request::builder().uri("/");
    for (name, value) in headers {
        builder = builder.header(*name, axum::http::HeaderValue::from_bytes(value.as_bytes()).unwrap());
    }
    let mut request = builder.body(axum::body::Body::empty()).unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::new(remote_addr.parse().unwrap(), 0)));

    Request::from_http(request)
}

const BRUCE: &[(&str, &str)] = &[("remote-user", "123456"), ("remote-preferred-name", "Bruce Dickinson")];

async fn sign_in(remote_addr: &str, headers: &[(&str, &str)]) -> Option<User> {
    try_get_proxy_authenticated_user_from_request(&request(remote_addr, headers)).await
}

async fn by_email(email: &str) -> laravel::Result<Option<User>> {
    User::first_where(User::email.eq(email)).await
}

async fn proxied_user() -> laravel::Result<User> {
    let mut user = User::factory().create().await?;
    update!(user {
        sso_id: Some("123456".to_owned()),
        sso_provider: Some("Reverse Proxy".to_owned()),
    })
    .await?;
    Ok(user)
}

/// What koel logs at each level while it runs, with each line's fields.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<Line>>>);

/// A log line's level, message and fields.
type Line = (tracing::Level, String, Vec<(String, String)>);

impl Logs {
    fn capture() -> (Self, tracing::subscriber::DefaultGuard) {
        let logs = Self::default();
        let guard = app::testing::log_to(logs.clone());
        (logs, guard)
    }

    /// The one line at `level`, as its message and fields.
    fn only(&self, level: tracing::Level) -> (String, Vec<(String, String)>) {
        let lines: Vec<_> = self
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|(logged, ..)| *logged == level)
            .map(|(_, message, fields)| (message.clone(), fields.clone()))
            .collect();
        assert_eq!(lines.len(), 1, "one {level} line: {lines:?}");
        lines.into_iter().next().unwrap()
    }
}

fn field<'a>(fields: &'a [(String, String)], name: &str) -> &'a str {
    fields
        .iter()
        .find(|(field, _)| field == name)
        .map_or_else(|| panic!("{name} in {fields:?}"), |(_, value)| value.as_str())
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Logs {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        #[derive(Default)]
        struct Fields(String, Vec<(String, String)>);
        impl tracing::field::Visit for Fields {
            fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
                self.1.push((field.name().to_owned(), value.to_owned()));
            }
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    self.0 = format!("{value:?}");
                } else {
                    self.1.push((field.name().to_owned(), format!("{value:?}")));
                }
            }
        }

        if event.metadata().target().starts_with("app") {
            let mut fields = Fields::default();
            event.record(&mut fields);
            self.0.lock().unwrap().push((*event.metadata().level(), fields.0, fields.1));
        }
    }
}

#[laravel::test(app = plus)]
async fn proxy_authenticate_new_user(_app: Application) -> laravel::Result<()> {
    let user = sign_in("192.168.1.127", BRUCE).await.expect("a user");

    let stored = by_email("123456@reverse.proxy").await?.expect("the stored user");
    assert_eq!(stored.id, user.id);
    assert_eq!(stored.name, "Bruce Dickinson");
    assert_eq!(stored.sso_id.as_deref(), Some("123456"));
    assert_eq!(stored.sso_provider.as_deref(), Some("Reverse Proxy"));
    assert_eq!(stored.avatar, None);
    assert_eq!(stored.role().await?, Role::User);
    assert!(stored.subsonic_api_key.is_some());

    Ok(())
}

#[laravel::test(app = plus)]
async fn proxy_authenticate_existing_user(_app: Application) -> laravel::Result<()> {
    let user = proxied_user().await?;
    let users = User::query().count().await?;

    let signed_in = sign_in("192.168.1.127", BRUCE).await.expect("a user");

    assert_eq!(signed_in.id, user.id);
    assert_eq!(User::query().count().await?, users);
    // Only an invited user takes the proxy's name.
    assert_eq!(User::find_or_fail(user.id).await?.name, user.name);

    Ok(())
}

#[laravel::test(app = plus)]
async fn proxy_authenticated_user_bypasses_two_factor_challenge(_app: Application) -> laravel::Result<()> {
    let mut user = proxied_user().await?;
    update!(user { two_factor_confirmed_at: Some(app::models::now()) }).await?;

    let signed_in = sign_in("192.168.1.127", BRUCE).await.expect("a user");

    assert_eq!(signed_in.id, user.id);

    Ok(())
}

#[laravel::test(app = plus)]
async fn proxy_authenticate_user_with_matching_email(_app: Application) -> laravel::Result<()> {
    let mut user = User::factory().create().await?;
    update!(user {
        email: "123456@reverse.proxy",
        avatar: Some("https://example.com/me.jpg".to_owned()),
    })
    .await?;

    let signed_in = sign_in("192.168.1.127", BRUCE).await.expect("a user");

    let stored = User::find_or_fail(user.id).await?;
    assert_eq!(signed_in.id, user.id);
    assert_eq!(stored.sso_id.as_deref(), Some("123456"));
    assert_eq!(stored.sso_provider.as_deref(), Some("Reverse Proxy"));
    assert_eq!(stored.avatar.as_deref(), Some("https://example.com/me.jpg"));

    Ok(())
}

#[laravel::test(app = plus)]
async fn proxy_authenticate_invited_user_accepts_invitation(_app: Application) -> laravel::Result<()> {
    let mut user = User::factory().create().await?;
    update!(user {
        email: "123456@reverse.proxy",
        name: "",
        invitation_token: Some("invite-me".to_owned()),
        invited_at: Some(app::models::now()),
    })
    .await?;

    sign_in("192.168.1.127", BRUCE).await.expect("a user");

    let stored = User::find_or_fail(user.id).await?;
    assert_eq!(stored.name, "Bruce Dickinson");
    assert!(!stored.is_prospect());
    assert!(stored.invitation_accepted_at.is_some());

    Ok(())
}

#[laravel::test(app = plus)]
async fn proxy_authenticate_with_disallowed_ip(_app: Application) -> laravel::Result<()> {
    let (logs, _guard) = Logs::capture();

    assert!(sign_in("255.168.1.127", BRUCE).await.is_none());

    let (message, fields) = logs.only(tracing::Level::WARN);
    assert_eq!(message, "[ProxyAuth] Remote address not in allow list");
    assert_eq!(field(&fields, "remote_addr"), "255.168.1.127");
    assert_eq!(field(&fields, "allow_list"), r#"["192.168.1.0/24"]"#);
    assert!(by_email("123456@reverse.proxy").await?.is_none());

    Ok(())
}

#[laravel::test(app = plus)]
async fn proxy_authenticate_with_missing_user_header(_app: Application) -> laravel::Result<()> {
    let (logs, _guard) = Logs::capture();

    assert!(
        sign_in("192.168.1.127", &[("remote-preferred-name", "Bruce Dickinson")])
            .await
            .is_none()
    );
    // PHP takes "0" as no header.
    assert!(sign_in("192.168.1.127", &[("remote-user", "0")]).await.is_none());

    let lines = logs.0.lock().unwrap().clone();
    assert_eq!(lines.len(), 2, "{lines:?}");
    for (level, message, fields) in lines {
        assert_eq!(level, tracing::Level::WARN);
        assert_eq!(message, "[ProxyAuth] User header not present on request");
        assert_eq!(field(&fields, "expected_header"), "remote-user");
        assert_eq!(field(&fields, "remote_addr"), "192.168.1.127");
    }

    Ok(())
}

#[laravel::test(app = empty_allow_list)]
async fn proxy_authentication_is_disabled_when_allow_list_empty(_app: Application) -> laravel::Result<()> {
    let (logs, _guard) = Logs::capture();

    assert!(sign_in("192.168.1.127", &[("remote-user", "123456")]).await.is_none());

    let (message, _) = logs.only(tracing::Level::WARN);
    assert_eq!(message, "[ProxyAuth] Remote address not in allow list");

    Ok(())
}

#[laravel::test(app = ipv6_allow_list)]
async fn proxy_authentication_allows_listed_addresses_and_networks(_app: Application) -> laravel::Result<()> {
    assert!(sign_in("10.0.0.1", &[("remote-user", "v4")]).await.is_some());
    assert!(sign_in("fd00:1234:ab::7", &[("remote-user", "v6")]).await.is_some());
    assert!(sign_in("10.0.0.2", &[("remote-user", "other v4")]).await.is_none());
    assert!(sign_in("fd00:1235::7", &[("remote-user", "other v6")]).await.is_none());
    // A client a trusted proxy names doesn't count: the request must come from the proxy itself.
    assert!(
        sign_in("203.0.113.9", &[("remote-user", "forwarded"), ("x-forwarded-for", "10.0.0.1")])
            .await
            .is_none()
    );

    Ok(())
}

#[laravel::test(app = plus)]
async fn proxy_authentication_preserves_email_when_identifier_is_valid_email(_app: Application) -> laravel::Result<()> {
    sign_in(
        "192.168.1.127",
        &[("remote-user", "bruce@iron.com"), ("remote-preferred-name", "Bruce Dickinson")],
    )
    .await
    .expect("a user");

    let stored = by_email("bruce@iron.com").await?.expect("the stored user");
    assert_eq!(stored.name, "Bruce Dickinson");
    assert_eq!(stored.sso_id.as_deref(), Some("bruce@iron.com"));

    Ok(())
}

#[laravel::test(app = plus)]
async fn proxy_authentication_falls_back_to_identifier_when_preferred_name_missing(
    _app: Application,
) -> laravel::Result<()> {
    sign_in("192.168.1.127", &[("remote-user", "alice")]).await.expect("a user");

    let stored = by_email("alice@reverse.proxy").await?.expect("the stored user");
    assert_eq!(stored.name, "alice");
    assert_eq!(stored.sso_id.as_deref(), Some("alice"));
    assert_eq!(stored.sso_provider.as_deref(), Some("Reverse Proxy"));

    Ok(())
}

/// Proxies send UTF-8 in their headers, as PHP reads them.
#[laravel::test(app = plus)]
async fn proxy_authentication_reads_utf8_headers(_app: Application) -> laravel::Result<()> {
    sign_in(
        "192.168.1.2",
        &[("remote-user", "björk"), ("remote-preferred-name", "Björk Guðmundsdóttir")],
    )
    .await
    .expect("a user");

    let stored = by_email("björk@reverse.proxy").await?.expect("the stored user");
    assert_eq!(stored.name, "Björk Guðmundsdóttir");
    assert_eq!(stored.sso_id.as_deref(), Some("björk"));

    Ok(())
}

#[laravel::test(app = manager_by_default)]
async fn proxy_authentication_logs_error_when_provisioning_fails(_app: Application) -> laravel::Result<()> {
    let (logs, _guard) = Logs::capture();

    assert!(sign_in("192.168.1.127", &[("remote-user", "alice")]).await.is_none());

    let (message, fields) = logs.only(tracing::Level::ERROR);
    assert_eq!(message, "[ProxyAuth] Failed to create or update user from SSO headers");
    assert_eq!(field(&fields, "expected_header"), "remote-user");
    assert_eq!(field(&fields, "remote_addr"), "192.168.1.127");
    assert!(by_email("alice@reverse.proxy").await?.is_none());

    Ok(())
}

/// PHP's `filter_var(.., FILTER_VALIDATE_EMAIL)` decides which identifiers are kept as emails.
#[laravel::test(app = plus)]
async fn identifiers_become_the_emails_php_makes(_app: Application) -> laravel::Result<()> {
    let Some(legacy) = app::testing::legacy_php() else {
        return Ok(());
    };
    let identifiers = [
        "bruce@iron.com",
        "Bruce.Dickinson+maiden@Iron.Example.co.uk",
        "alice",
        "alice@localhost",
        "a@b.c",
        "a@b.c1",
        "a@1.com",
        "a@xn--bcher-kva.example",
        "a@-bad.com",
        "a@bad-.com",
        "a@b..com",
        ".a@b.com",
        "a.@b.com",
        "a..b@c.com",
        "\"quoted name\"@example.com",
        "\"a\\\"b\"@example.com",
        "user@[192.168.1.1]",
        "user@[256.1.1.1]",
        "user@[IPv6:2001:db8::1]",
        "üser@example.com",
        "user@exämple.org",
        "a b@example.com",
        "user@example.com.",
        "first@second@example.com",
        "x@xn--abc",
        &format!("{}@example.com", "a".repeat(64)),
        &format!("{}@example.com", "a".repeat(65)),
        &format!("a@{}.com", "b".repeat(63)),
        &format!("a@{}.com", "b".repeat(64)),
    ];

    let script = r#"foreach (json_decode(stream_get_contents(STDIN)) as $id) {
        echo (filter_var($id, FILTER_VALIDATE_EMAIL) ?: "$id@reverse.proxy"), "\n";
    }"#;
    let mut php = std::process::Command::new("php")
        .args(["-r", script])
        .current_dir(&legacy)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    std::io::Write::write_all(
        php.stdin.as_mut().unwrap(),
        serde_json::to_string(&identifiers)?.as_bytes(),
    )?;
    let expected = String::from_utf8(php.wait_with_output()?.stdout)?;

    for (identifier, expected) in identifiers.iter().zip(expected.lines()) {
        let user = sign_in("192.168.1.127", &[("remote-user", identifier)])
            .await
            .unwrap_or_else(|| panic!("a user for {identifier}"));
        assert_eq!(user.email, expected, "the email of {identifier}");
    }

    Ok(())
}
