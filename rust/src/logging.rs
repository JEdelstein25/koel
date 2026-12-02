//! The `single` and `daily` channels of koel's config/logging.php, which Laravel Rust doesn't
//! have: lines in Monolog's format, the one PHP's Laravel writes, appended to the PHP app's
//! `storage/logs/laravel.log`, or to `laravel-YYYY-MM-DD.log` with 7 days of files kept.
//!
//! ```text
//! [2026-12-02 05:46:28] production.WARNING: Scan failed {"path":"/music/a.mp3"} {"request_id":"7b8b…","user_id":3}
//! ```
//!
//! The first object holds the event's fields, the second the values added to the context, such
//! as the request's `request_id` and `user_id`, which a queued job keeps from the request that
//! dispatched it. Either is left empty when there are none, as PHP leaves them. Times are UTC,
//! koel's fixed timezone.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use laravel::config::{Config, Env};
use laravel::context::{self, Context};
use laravel::foundation::LogLayers;
use laravel::time::Timestamp;
use serde_json::{Map, Value};
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{self, Layer};
use tracing_subscriber::{EnvFilter, Registry};

use crate::config::logging::{Channel, KoelLogging};

/// How many files the `daily` channel keeps, as config/logging.php's `days`.
const DAYS: usize = 7;

/// Moves `LOG_CHANNEL` to `KOEL_LOG_CHANNEL`, for the application's `with_envs`. Laravel Rust
/// 0.1.4 reads `LOG_CHANNEL` as its own list of destinations before koel's config runs, and
/// refuses to start on PHP's channel names, such as `stack` and `single`; koel's config reads
/// `KOEL_LOG_CHANNEL` first (see [`crate::config::logging`]).
#[must_use]
pub fn php_channel_env(env: &Env) -> Vec<(&'static str, String)> {
    match env.get::<String>("LOG_CHANNEL") {
        Some(channel) => vec![("LOG_CHANNEL", String::new()), ("KOEL_LOG_CHANNEL", channel)],
        None => Vec::new(),
    }
}

/// Adds koel's file channel, when `LOG_CHANNEL` picks one, to the application's logger.
pub fn configure(logging: &mut LogLayers, config: &Config) {
    if let Some(layer) = file_layer(config) {
        logging.layer(layer);
    }
}

/// The layer that writes koel's log file, filtered by `LOG_LEVEL`, or `None` when `LOG_CHANNEL`
/// is `stderr`.
#[must_use]
pub fn file_layer(config: &Config) -> Option<Box<dyn Layer<Registry> + Send + Sync>> {
    let directory = config.app.base_path.join(&config.logging.path);
    let file = match config.section::<KoelLogging>().channel {
        Channel::Single => LogFile::Single(directory.join("laravel.log")),
        Channel::Daily => LogFile::Daily(directory),
        Channel::Stderr => return None,
    };
    let layer = MonologLines {
        environment: config.app.env.to_string(),
        file,
        open: Mutex::new(None),
    };

    Some(layer.with_filter(EnvFilter::new(config.logging.level.as_str())).boxed())
}

enum LogFile {
    /// The file.
    Single(PathBuf),
    /// The directory of the daily files.
    Daily(PathBuf),
}

impl LogFile {
    fn path(&self, now: Timestamp) -> PathBuf {
        match self {
            Self::Single(path) => path.clone(),
            Self::Daily(directory) => directory.join(format!("laravel-{}.log", now.strftime("%Y-%m-%d"))),
        }
    }
}

struct MonologLines {
    environment: String,
    file: LogFile,
    /// The file being written, and its path.
    open: Mutex<Option<(PathBuf, File)>>,
}

impl MonologLines {
    fn line(&self, now: Timestamp, event: &Event<'_>) -> String {
        let mut fields = Fields::default();
        event.record(&mut fields);

        let extra = Context::current().map(|_| context::all()).unwrap_or_default();

        format!(
            "[{}] {}.{}: {} {} {}\n",
            now.strftime("%Y-%m-%d %H:%M:%S"),
            self.environment,
            level_name(*event.metadata().level()),
            fields.message,
            json_or_nothing(&fields.context),
            json_or_nothing(&extra),
        )
    }

    fn write(&self, now: Timestamp, line: &str) -> std::io::Result<()> {
        let path = self.file.path(now);
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);

        let file = match &mut *open {
            Some((open_path, file)) if *open_path == path => file,
            open => {
                if let Some(directory) = path.parent() {
                    fs::create_dir_all(directory)?;
                }
                let file = OpenOptions::new().create(true).append(true).open(&path)?;
                if let LogFile::Daily(directory) = &self.file {
                    prune(directory)?;
                }
                &mut open.insert((path, file)).1
            }
        };

        file.write_all(line.as_bytes())
    }
}

impl<S: Subscriber> Layer<S> for MonologLines {
    fn on_event(&self, event: &Event<'_>, _: layer::Context<'_, S>) {
        let now = Timestamp::now();
        let line = self.line(now, event);

        // Monolog throws when it can't write; a logger has nowhere better to say so...
        if let Err(error) = self.write(now, &line) {
            eprintln!("koel couldn't write its log file: {error}");
        }
    }
}

/// Deletes the oldest daily files beyond [`DAYS`], as Monolog's `RotatingFileHandler` does.
fn prune(directory: &Path) -> std::io::Result<()> {
    let mut files: Vec<PathBuf> = fs::read_dir(directory)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_prefix("laravel-")?.strip_suffix(".log"))
                .is_some_and(|date| {
                    date.len() == 10
                        && date.bytes().enumerate().all(|(i, byte)| {
                            if i == 4 || i == 7 {
                                byte == b'-'
                            } else {
                                byte.is_ascii_digit()
                            }
                        })
                })
        })
        .collect();
    files.sort_unstable_by(|a, b| b.cmp(a));

    for old in files.into_iter().skip(DAYS) {
        fs::remove_file(old)?;
    }

    Ok(())
}

/// Monolog's level names. `tracing` has no `notice` or `critical`, and Monolog has no `trace`.
fn level_name(level: Level) -> &'static str {
    match level {
        Level::TRACE | Level::DEBUG => "DEBUG",
        Level::INFO => "INFO",
        Level::WARN => "WARNING",
        Level::ERROR => "ERROR",
    }
}

/// PHP's JSON for the context and extra objects (unescaped slashes and Unicode, as serde_json
/// writes them), or nothing when the object is empty.
fn json_or_nothing(values: &Map<String, Value>) -> String {
    if values.is_empty() {
        String::new()
    } else {
        Value::Object(values.clone()).to_string()
    }
}

#[derive(Default)]
struct Fields {
    message: String,
    context: Map<String, Value>,
}

impl Fields {
    fn insert(&mut self, field: &Field, value: Value) {
        match field.name() {
            "message" => {
                self.message = match value {
                    Value::String(message) => message,
                    other => other.to_string(),
                }
            }
            // The `log` crate's records, such as SQLx's, carry where they came from...
            name if name.starts_with("log.") => {}
            name => {
                self.context.insert(name.to_owned(), value);
            }
        }
    }
}

impl Visit for Fields {
    fn record_f64(&mut self, field: &Field, value: f64) {
        self.insert(field, Value::from(value));
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.insert(field, Value::from(value));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.insert(field, Value::from(value));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.insert(field, Value::from(value));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.insert(field, Value::from(value));
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        self.insert(field, Value::from(value.to_string()));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.insert(field, Value::from(format!("{value:?}")));
    }
}
