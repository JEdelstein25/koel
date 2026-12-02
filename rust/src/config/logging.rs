//! koel's config/logging.php. `LOG_CHANNEL` names one of its channels, not Laravel Rust's list of
//! destinations: `stack` (the default, which is `single`), `single`, `daily` and `stderr`.
//! `single` and `daily` write PHP's files in the PHP app's `storage/logs` (see [`crate::logging`]),
//! so both apps share one log while they run side by side.

use laravel::config::logging::{LogChannel, LogLevel, Logging};
use laravel::config::{self, Env, Section};

/// Where koel's logs go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Channel {
    /// `storage/logs/laravel.log`, for `stack` and `single`.
    #[default]
    Single,
    /// `storage/logs/laravel-YYYY-MM-DD.log`, keeping 7 days of files.
    Daily,
    /// Standard error, through Laravel Rust's own channel.
    Stderr,
}

#[derive(Clone, Debug, Section)]
pub struct KoelLogging {
    #[env(with = channel)]
    pub channel: Channel,
}

/// `LOG_LEVEL` filters every channel, as Laravel Rust reads it (with PHP's level names, such as
/// `notice` and `critical`). config/logging.php logs `debug` and up; without `LOG_LEVEL`, koel's own
/// `debug` lines are kept and the framework's (every query, cache key and request) are not, since
/// PHP never logs those.
#[config::section]
fn logging(env: &Env) -> Logging {
    // Not `Logging::from_env`, which refuses PHP's channel names in `LOG_CHANNEL`...
    Logging {
        level: env
            .get::<LogLevel>("RUST_LOG")
            .or_else(|| env.get("LOG_LEVEL"))
            .unwrap_or_else(|| "info,app=debug".parse().expect("the default level parses")),
        format: env.get("LOG_FORMAT").unwrap_or_default(),
        channels: match channel(env) {
            Some(Channel::Stderr) => vec![LogChannel::stderr()],
            _ => Vec::new(),
        },
        path: "../storage/logs".into(),
        days: 7,
    }
}

/// `LOG_CHANNEL`, which [`crate::logging::php_channel_env`] moves to `KOEL_LOG_CHANNEL`.
///
/// PHP falls back to an emergency logger that writes `storage/logs/laravel.log` when `LOG_CHANNEL`
/// names a channel it can't build; the channels koel doesn't port (`slack`, `syslog`) do the same.
/// `errorlog` is PHP's `error_log()`, which goes to standard error.
#[expect(
    clippy::unnecessary_wraps,
    reason = "`#[env(with = ..)]` takes a function that returns an `Option`"
)]
fn channel(env: &Env) -> Option<Channel> {
    let channel = env.get::<String>("KOEL_LOG_CHANNEL").or_else(|| env.get("LOG_CHANNEL"));

    Some(match channel.as_deref().map(str::trim) {
        Some("daily") => Channel::Daily,
        Some("stderr" | "errorlog") => Channel::Stderr,
        _ => Channel::Single,
    })
}
