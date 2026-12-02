//! Error reports and traces sent to Sentry, in place of sentry-laravel (and of Nightwatch, which
//! has no Rust agent).
//!
//! Errors: Laravel Rust logs every failure it reports (a handler's or middleware's error or panic
//! answered with a 5xx, a failed job, task, scheduled task or command) at the `error` level under
//! the `laravel::errors` target. [`layer`] sends each of those lines to Sentry as one event, tagged
//! with the request's `route` and `method` and carrying the request context's `user_id`, the user
//! PHP's events name. Like sentry-laravel with `send_default_pii` off, an event has no request body,
//! cookies, headers, query string or IP address; it leaves out the path too, which can hold tokens
//! (such as a password reset's), since the route names the endpoint. Other `error` lines aren't
//! sent, as PHP's `Log::error` calls aren't.
//!
//! Traces: with `SENTRY_TRACES_SAMPLE_RATE` set, [`export_traces`] points Laravel Rust's
//! OpenTelemetry exporter at the DSN's project, which spans every request, command, job, query,
//! cache call and outgoing request.
//!
//! Without a DSN, neither sends anything.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use laravel::config::opentelemetry::{OpenTelemetry, Sampler};
use laravel::config::{Config, Env};
use laravel::context::{self, Context};
use sentry::protocol::{Event, Exception, Level, Request, User, Value};
use sentry::types::Dsn;
use tracing::Subscriber;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing_subscriber::Registry;
use tracing_subscriber::layer::{self, Layer};
use tracing_subscriber::registry::LookupSpan;

use crate::config::sentry::Sentry;

/// The target of the line Laravel Rust logs for each error it reports.
const ERRORS_TARGET: &str = "laravel::errors";
/// The target of each request's span.
const REQUEST_TARGET: &str = "laravel::request";
/// How long reporting an error may wait for Sentry. PHP's SDK sends each event before it moves on,
/// and so does this, so a command that fails and exits still reports.
const SEND_TIMEOUT: Duration = Duration::from_secs(2);

/// The layer that sends reported errors to Sentry, or `None` without a DSN.
#[must_use]
pub fn layer(config: &Config) -> Option<Box<dyn Layer<Registry> + Send + Sync>> {
    let sentry = config.section::<Sentry>();
    let dsn = parse_dsn(sentry)?;

    let mut options = sentry::ClientOptions::new()
        .environment(sentry.environment.clone().unwrap_or_else(|| config.app.env.to_string()))
        .sample_rate(sentry.sample_rate)
        .send_default_pii(false);
    options.dsn = Some(dsn);
    options.release = sentry.release.clone().map(Into::into);
    let client = sentry::Client::with_options(sentry::apply_defaults(options));

    Some(
        ErrorReports {
            client: Arc::new(client),
        }
        .boxed(),
    )
}

/// Blanks `SENTRY_DSN` when `laravel_dsn`, the raw value of `SENTRY_LARAVEL_DSN`, is set but blank,
/// for the application's `with_envs`: PHP's `env('SENTRY_LARAVEL_DSN', env('SENTRY_DSN'))` is then
/// `''`, which turns reporting off, so blanking it stops reporting even with `SENTRY_DSN` set.
/// Laravel Rust's `Env::get` reads a blank variable as unset, so `main` passes the raw value.
/// `null` stays a fallback, as PHP reads it as `null`.
#[must_use]
pub fn php_dsn_env(laravel_dsn: Option<&str>) -> Vec<(&'static str, String)> {
    let Some(value) = laravel_dsn else {
        return Vec::new();
    };
    let value = ['"', '\'']
        .into_iter()
        .find_map(|quote| value.strip_prefix(quote)?.strip_suffix(quote))
        .unwrap_or(value);

    if value.is_empty() || value.eq_ignore_ascii_case("empty") || value.eq_ignore_ascii_case("(empty)") {
        vec![("SENTRY_DSN", String::new())]
    } else {
        Vec::new()
    }
}

/// Exports traces to the DSN's project through Sentry's OTLP endpoint, keeping
/// `SENTRY_TRACES_SAMPLE_RATE` of them, unless `OTEL_*` variables name an endpoint of their own or
/// turn exporting off.
pub fn export_traces(config: &mut Config, env: &Env) {
    let sentry = Sentry::from_env(env);
    let Some(rate) = sentry.traces_sample_rate else {
        return;
    };
    if env.get("OTEL_SDK_DISABLED").unwrap_or(false) || OpenTelemetry::from_env(env).endpoint.is_some() {
        return;
    }
    let Some(dsn) = parse_dsn(&sentry) else {
        return;
    };

    let envelope = dsn.envelope_api_url().to_string();
    let base = envelope.strip_suffix("envelope/").unwrap_or(&envelope);
    config.opentelemetry.endpoint = Some(format!("{base}integration/otlp/v1/traces"));
    config.opentelemetry.headers.insert(
        "x-sentry-auth".to_owned(),
        format!("sentry sentry_key={}", dsn.public_key()),
    );
    config.opentelemetry.sampler = Sampler::ParentBasedTraceIdRatio(rate.clamp(0.0, 1.0));
}

fn parse_dsn(sentry: &Sentry) -> Option<Dsn> {
    let dsn = sentry.dsn.as_deref()?;

    match dsn.parse() {
        Ok(dsn) => Some(dsn),
        Err(error) => {
            tracing::warn!(%error, "SENTRY_LARAVEL_DSN isn't a valid Sentry DSN, so errors aren't reported");
            None
        }
    }
}

struct ErrorReports {
    client: Arc<sentry::Client>,
}

impl<S> Layer<S> for ErrorReports
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(&self, attributes: &Attributes<'_>, id: &Id, ctx: layer::Context<'_, S>) {
        let metadata = attributes.metadata();
        if metadata.target() != REQUEST_TARGET || metadata.name() != "request" {
            return;
        }
        let Some(span) = ctx.span(id) else { return };

        let mut fields = RequestFields::default();
        attributes.record(&mut fields);
        span.extensions_mut().insert(fields);
    }

    // The router records the route once it matches one...
    fn on_record(&self, id: &Id, values: &Record<'_>, ctx: layer::Context<'_, S>) {
        let Some(span) = ctx.span(id) else { return };
        let mut extensions = span.extensions_mut();
        if let Some(fields) = extensions.get_mut::<RequestFields>() {
            values.record(fields);
        }
    }

    fn on_event(&self, event: &tracing::Event<'_>, ctx: layer::Context<'_, S>) {
        if event.metadata().target() != ERRORS_TARGET {
            return;
        }

        let mut error = ErrorFields::default();
        event.record(&mut error);

        let request = ctx.event_scope(event).and_then(|scope| {
            scope
                .from_root()
                .find_map(|span| span.extensions().get::<RequestFields>().cloned())
        });

        self.client.capture_event(report(error, request), None);
        self.client.flush(Some(SEND_TIMEOUT));
    }
}

/// The event for a reported error.
fn report(error: ErrorFields, request: Option<RequestFields>) -> Event<'static> {
    let mut event = Event {
        level: Level::Error,
        logger: Some(ERRORS_TARGET.to_owned()),
        ..Default::default()
    };
    event.exception.values.push(Exception {
        ty: error.r#type.unwrap_or_else(|| "Error".to_owned()),
        value: Some(error.message),
        ..Default::default()
    });
    if let Some(location) = error.location {
        event.extra.insert("location".to_owned(), Value::from(location));
    }
    if let Some(causes) = error.causes {
        event.extra.insert(
            "causes".to_owned(),
            serde_json::from_str(&causes).unwrap_or(Value::from(causes)),
        );
    }

    if let Some(request) = request {
        if let Some(route) = &request.route {
            event.transaction = Some(format!("{} {route}", request.method));
            event.tags.insert("route".to_owned(), route.clone());
        }
        event.tags.insert("method".to_owned(), request.method.clone());
        event.request = Some(Request {
            method: Some(request.method),
            ..Default::default()
        });
    }

    // The request's (or the job's) context, as koel's log lines carry it...
    let values = Context::current().map(|_| context::all()).unwrap_or_default();
    if let Some(id) = values.get("user_id").filter(|id| !id.is_null()) {
        event.user = Some(User {
            id: Some(id.to_string().trim_matches('"').to_owned()),
            ..Default::default()
        });
    }
    if let Some(Value::String(id)) = values.get("request_id") {
        event.tags.insert("request_id".to_owned(), id.clone());
    }

    event
}

/// What a request's span says about it.
#[derive(Clone, Default)]
struct RequestFields {
    method: String,
    route: Option<String>,
}

impl Visit for RequestFields {
    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "method" => value.clone_into(&mut self.method),
            "route" => self.route = Some(value.to_owned()),
            _ => {}
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if matches!(field.name(), "method" | "route") {
            self.record_str(field, &format!("{value:?}"));
        }
    }
}

/// The fields of a reported error's line.
#[derive(Default)]
struct ErrorFields {
    message: String,
    r#type: Option<String>,
    location: Option<String>,
    causes: Option<String>,
}

impl Visit for ErrorFields {
    fn record_str(&mut self, field: &Field, value: &str) {
        let value = value.to_owned();
        match field.name() {
            "message" => self.message = value,
            "type" | "r#type" => self.r#type = Some(value),
            "location" => self.location = Some(value),
            "causes" => self.causes = Some(value),
            _ => {}
        }
    }

    // `%` fields and the message arrive formatted...
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.record_str(field, &format!("{value:?}"));
    }
}
