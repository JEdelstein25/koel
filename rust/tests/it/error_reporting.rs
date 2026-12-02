//! Reported errors reach Sentry (sentry-laravel's role) with the request's route, method and user,
//! and nothing private; without a DSN nothing is sent.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex, OnceLock};

use app::http::auth::ApiToken;
use app::models::User;
use app::services::token_manager;
use laravel::auth::Authenticate;
use laravel::config::opentelemetry::Sampler;
use laravel::testing::prelude::*;
use serde_json::Value;
use tracing::Dispatch;
use tracing::subscriber::DefaultGuard;
use tracing_subscriber::layer::SubscriberExt;

/// A stand-in for Sentry's ingest API that keeps every request it gets.
#[derive(Clone)]
struct FakeSentry {
    port: u16,
    requests: Arc<Mutex<Vec<FakeRequest>>>,
}

#[derive(Debug)]
struct FakeRequest {
    path: String,
    /// The request line and headers, lowercased.
    head: String,
    body: String,
}

impl FakeSentry {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let fake = Self {
            port: listener.local_addr().unwrap().port(),
            requests: Arc::default(),
        };
        let requests = Arc::clone(&fake.requests);

        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    head.push_str(&line.to_ascii_lowercase());
                }
                let length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .map_or(0, |length| length.trim().parse().unwrap());
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();

                requests.lock().unwrap().push(FakeRequest {
                    path: head.split(' ').nth(1).unwrap_or_default().to_owned(),
                    head: head.clone(),
                    body: String::from_utf8_lossy(&body).into_owned(),
                });
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
            }
        });

        fake
    }

    fn dsn(&self) -> String {
        format!("http://koel-public-key@127.0.0.1:{}/42", self.port)
    }

    fn requests(&self) -> std::sync::MutexGuard<'_, Vec<FakeRequest>> {
        self.requests.lock().unwrap()
    }
}

/// The events in an envelope: a header line, then a header line and a payload line per item.
fn events(envelope: &str) -> Vec<Value> {
    let lines: Vec<&str> = envelope.lines().collect();

    lines
        .windows(2)
        .skip(1)
        .filter(|pair| serde_json::from_str::<Value>(pair[0]).is_ok_and(|header| header["type"] == "event"))
        .map(|pair| serde_json::from_str(pair[1]).unwrap())
        .collect()
}

fn test_routes(route: &mut Router) {
    route.prefix("/test").group(|route| {
        route
            .post("/scrobble/{song}", async || -> laravel::Result<StatusCode> {
                Err(laravel::Error::msg("the scrobbler fell over"))
            })
            .middleware(Authenticate::via::<ApiToken>());
        route.get("/panics", async || -> StatusCode { panic!("the queue is in a knot") });
        route.get("/missing", async || -> laravel::Result<StatusCode> { Err(laravel::abort(404)) });
    });
}

fn app_with(env: &[(&str, &str)]) -> Application {
    app::testing::configure()
        .with_envs(env.iter().copied())
        .with_routing(|routing, _| {
            routing.api(test_routes);
        })
        .create()
}

/// Sends the thread's log lines to the app's Sentry layer until the guard drops, as `main` installs
/// it for the whole process.
fn report_to_sentry(app: &Application) -> DefaultGuard {
    // `tracing` caches each callsite's interest for every thread, and while only one thread has a
    // subscriber of its own it asks that thread's alone: a test thread without one that reaches the
    // framework's request and error lines first would turn them off here too. A second subscriber,
    // which stays idle, makes it ask every subscriber...
    static ASK_EVERY_SUBSCRIBER: OnceLock<Dispatch> = OnceLock::new();
    ASK_EVERY_SUBSCRIBER.get_or_init(|| Dispatch::new(tracing_subscriber::registry()));

    let layer = app::error_reporting::layer(app.config()).expect("a DSN");
    let guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(layer));
    tracing::callsite::rebuild_interest_cache();

    guard
}

async fn signed_in(app: &Application) -> (i64, String) {
    app.scope(async || {
        let user = User::factory().create().await.unwrap();
        let token = token_manager::create_token(&user, &["*"]).await.unwrap();

        (user.id, token.plain_text_token)
    })
    .await
}

#[laravel::test]
async fn an_error_is_reported_once_with_the_route_method_and_user_and_nothing_private() {
    let sentry = FakeSentry::start();
    let app = app_with(&[("SENTRY_LARAVEL_DSN", &sentry.dsn()), ("SENTRY_ENVIRONMENT", "staging")]);
    let _reporting = report_to_sentry(&app);
    let (user_id, token) = signed_in(&app).await;

    let response = app
        .post("/api/test/scrobble/7c9e6679?api_token=query-secret")
        .token(&token)
        .header("cookie", "koel_session=cookie-secret")
        .json(serde_json::json!({ "password": "body-secret" }))
        .await;
    response.assert_status(500);
    let request_id = response.header("x-request-id").unwrap().to_owned();

    let requests = sentry.requests();
    assert_eq!(requests.len(), 1, "{requests:#?}");
    let envelope = &requests[0];
    assert_eq!(envelope.path, "/api/42/envelope/");
    assert!(envelope.head.contains("sentry_key=koel-public-key"), "{}", envelope.head);

    let events = events(&envelope.body);
    assert_eq!(events.len(), 1, "{}", envelope.body);
    let event = &events[0];
    assert_eq!(event["environment"], "staging");
    assert_eq!(event["exception"]["values"][0]["value"], "the scrobbler fell over");
    assert_eq!(event["tags"]["route"], "/api/test/scrobble/{song}", "{event:#}");
    assert_eq!(event["tags"]["method"], "POST");
    assert_eq!(event["tags"]["request_id"], request_id.as_str());
    assert_eq!(event["transaction"], "POST /api/test/scrobble/{song}");
    assert_eq!(event["user"], serde_json::json!({ "id": user_id.to_string() }));

    for private in [token.as_str(), "cookie-secret", "body-secret", "query-secret", "7c9e6679"] {
        assert!(!envelope.body.contains(private), "the event has {private:?}: {}", envelope.body);
    }
    let lowercase = envelope.body.to_ascii_lowercase();
    for private in ["authorization", "cookie", "ip_address"] {
        assert!(!lowercase.contains(private), "the event has {private:?}: {}", envelope.body);
    }
}

#[laravel::test]
async fn a_panic_is_reported_and_errors_below_500_are_not() {
    let sentry = FakeSentry::start();
    // `SENTRY_DSN` works too...
    let app = app_with(&[("SENTRY_DSN", &sentry.dsn())]);
    let _reporting = report_to_sentry(&app);

    app.get("/api/test/missing").await.assert_not_found();
    tracing::error!("an error koel logs, which PHP doesn't send to Sentry either");
    assert!(sentry.requests().is_empty(), "{:#?}", sentry.requests());

    app.get("/api/test/panics").await.assert_status(500);

    let requests = sentry.requests();
    assert_eq!(requests.len(), 1, "{requests:#?}");
    let events = events(&requests[0].body);
    assert_eq!(events.len(), 1);
    let message = events[0]["exception"]["values"][0]["value"].as_str().unwrap();
    assert!(message.ends_with(": the queue is in a knot"), "{message}");
    assert_eq!(events[0]["tags"]["route"], "/api/test/panics");
    assert_eq!(events[0]["environment"], "testing");
    assert!(events[0].get("user").is_none(), "a guest: {:#}", events[0]);
}

#[laravel::test]
async fn without_a_dsn_nothing_is_sent() {
    let sentry = FakeSentry::start();
    let app = app_with(&[("SENTRY_LARAVEL_DSN", ""), ("SENTRY_TRACES_SAMPLE_RATE", "1")]);

    assert!(app::error_reporting::layer(app.config()).is_none());
    assert_eq!(app.config().opentelemetry.endpoint, None);

    app.get("/api/test/panics").await.assert_status(500);
    assert!(sentry.requests().is_empty(), "{:#?}", sentry.requests());
}

/// An app given `SENTRY_LARAVEL_DSN`'s raw value as `main` gives it.
fn app_with_laravel_dsn(laravel_dsn: &str, env: &[(&str, &str)]) -> Application {
    app::testing::configure()
        .with_envs([("SENTRY_LARAVEL_DSN", laravel_dsn)])
        .with_envs(env.iter().copied())
        .with_envs(app::error_reporting::php_dsn_env(Some(laravel_dsn)))
        .with_routing(|routing, _| {
            routing.api(test_routes);
        })
        .create()
}

#[laravel::test]
async fn a_blank_sentry_laravel_dsn_turns_reporting_off_even_with_sentry_dsn_set() {
    let sentry = FakeSentry::start();
    let dsn = sentry.dsn();

    for blank in ["", "\"\"", "(empty)", "EMPTY"] {
        let app = app_with_laravel_dsn(
            blank,
            &[("SENTRY_DSN", &dsn), ("SENTRY_TRACES_SAMPLE_RATE", "1"), ("OTEL_SDK_DISABLED", "false")],
        );

        assert!(app::error_reporting::layer(app.config()).is_none(), "{blank:?}");
        assert_eq!(app.config().opentelemetry.endpoint, None, "{blank:?}");
        app.get("/api/test/panics").await.assert_status(500);
    }
    assert!(sentry.requests().is_empty(), "{:#?}", sentry.requests());

    // PHP reads `null` as no value, so `SENTRY_DSN` still counts...
    let app = app_with_laravel_dsn("null", &[("SENTRY_DSN", &dsn)]);
    let _reporting = report_to_sentry(&app);
    app.get("/api/test/panics").await.assert_status(500);
    assert_eq!(sentry.requests().len(), 1);
}

#[laravel::test]
async fn traces_go_to_the_dsns_project_when_a_traces_sample_rate_is_set() {
    let dsn = "https://koel-public-key@o7.ingest.us.sentry.io/42";
    // Laravel Rust's tests turn exporting off, and so does Sentry's DSN then...
    let traced = app_with(&[("SENTRY_LARAVEL_DSN", dsn), ("SENTRY_TRACES_SAMPLE_RATE", "1")]);
    assert_eq!(traced.config().opentelemetry.endpoint, None);
    let exporting = ("OTEL_SDK_DISABLED", "false");

    let untraced = app_with(&[("SENTRY_LARAVEL_DSN", dsn), exporting]);
    assert_eq!(untraced.config().opentelemetry.endpoint, None);

    let traced = app_with(&[("SENTRY_LARAVEL_DSN", dsn), ("SENTRY_TRACES_SAMPLE_RATE", "0.25"), exporting]);
    let otel = &traced.config().opentelemetry;
    assert_eq!(
        otel.endpoint.as_deref(),
        Some("https://o7.ingest.us.sentry.io/api/42/integration/otlp/v1/traces")
    );
    assert_eq!(
        otel.headers.get("x-sentry-auth").map(String::as_str),
        Some("sentry sentry_key=koel-public-key")
    );
    assert_eq!(otel.sampler, Sampler::ParentBasedTraceIdRatio(0.25));

    // An endpoint of its own wins...
    let elsewhere = app_with(&[
        ("SENTRY_LARAVEL_DSN", dsn),
        ("SENTRY_TRACES_SAMPLE_RATE", "0.25"),
        ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:4318"),
        exporting,
    ]);
    assert_eq!(
        elsewhere.config().opentelemetry.endpoint.as_deref(),
        Some("http://127.0.0.1:4318/v1/traces")
    );
}
