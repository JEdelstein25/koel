//! sentry-laravel's config/sentry.php, which koel doesn't publish, so its defaults apply: the DSN
//! is `SENTRY_LARAVEL_DSN` or else `SENTRY_DSN`, and an empty one sends nothing (see
//! [`crate::error_reporting`]).

use laravel::config::{Env, Section};

#[derive(Clone, Debug, Section)]
pub struct Sentry {
    #[env(with = dsn)]
    pub dsn: Option<String>,
    /// Defaults to `APP_ENV`, as sentry-laravel's does.
    #[env("SENTRY_ENVIRONMENT")]
    pub environment: Option<String>,
    #[env("SENTRY_RELEASE")]
    pub release: Option<String>,
    /// The share of errors sent.
    #[env("SENTRY_SAMPLE_RATE", default = 1.0)]
    pub sample_rate: f32,
    /// The share of requests, commands and jobs whose traces are sent; none without it.
    #[env("SENTRY_TRACES_SAMPLE_RATE")]
    pub traces_sample_rate: Option<f64>,
}

/// PHP's `env('SENTRY_LARAVEL_DSN', env('SENTRY_DSN'))`, except that an empty `SENTRY_LARAVEL_DSN`,
/// as .env.example has, falls back to `SENTRY_DSN` instead of turning reporting off.
fn dsn(env: &Env) -> Option<String> {
    env.get::<String>("SENTRY_LARAVEL_DSN")
        .or_else(|| env.get("SENTRY_DSN"))
        .filter(|dsn| dsn != "null")
}
