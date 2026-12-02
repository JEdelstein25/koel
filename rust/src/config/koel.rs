//! koel's own settings: config/koel.php, plus `TRUSTED_HOSTS` (config/app.php) and
//! `TRUSTED_PROXIES` (config/trustedproxy.php). Its `services` are in
//! [`integrations`](super::integrations).

use std::path::PathBuf;

use laravel::config::{Env, Section};
use laravel::time::ExactDuration;

#[derive(Clone, Debug, Section)]
pub struct Koel {
    /// Where media is stored: `local`, `sftp`, `s3`, `dropbox`, or `webdav`.
    #[env("STORAGE_DRIVER", default = "local")]
    pub storage_driver: String,
    /// The absolute path to the media library on the local filesystem.
    #[env("MEDIA_PATH")]
    pub media_path: Option<PathBuf>,
    /// Where transcodes, podcast episodes, and downloaded media are kept.
    #[env(with = artifacts_path)]
    pub artifacts_path: PathBuf,
    /// Where uploaded and fetched images are stored.
    #[env("IMAGE_STORAGE_DIR", default = "storage/images")]
    pub image_storage_dir: String,
    /// The largest file a presigned upload accepts, in bytes.
    #[env(with = presigned_upload_max_size)]
    pub presigned_upload_max_size: u64,
    /// The CDN that serves static assets, if any.
    #[env("CDN_URL")]
    pub cdn_url: Option<String>,
    /// Where assets are served from when there is no CDN: config/app.php's `asset_url`. Without
    /// it, assets come from the host the request came in on.
    #[env("ASSET_URL")]
    pub asset_url: Option<String>,
    #[env("ALLOW_DOWNLOAD", default = true)]
    pub allow_download: bool,
    /// Whether model writes made during a request are audited: config/audit.php's `enabled`.
    #[env("AUDITING_ENABLED", default = true)]
    pub auditing_enabled: bool,
    #[env("MEDIA_BROWSER_ENABLED", default = false)]
    pub media_browser_enabled: bool,
    #[env("CLEAN_URLS_ENABLED", default = false)]
    pub clean_urls_enabled: bool,
    #[env("EMBED_ENABLED", default = true)]
    pub embed_enabled: bool,
    #[env("PODCASTS_ENABLED", default = true)]
    pub podcasts_enabled: bool,
    #[env("RADIO_ENABLED", default = true)]
    pub radio_enabled: bool,
    #[env("AI_ENABLED", default = false)]
    pub ai_enabled: bool,
    /// Whether koel runs as the public demo.
    #[env("KOEL_DEMO", default = false)]
    pub demo: bool,
    /// The license API (`LemonSqueezyConnector`'s base URL, which PHP hard-codes). Rust reads it
    /// from `KOEL_LICENSE_API_URL` so tests and side-by-side checks can point it at a fake.
    #[env("KOEL_LICENSE_API_URL", default = "https://licenses.koel.dev/v1/")]
    pub license_api_url: String,
    /// The store an activated license must come from (config/lemonsqueezy.php's `store_id`, which
    /// PHP hard-codes). Rust reads it from `KOEL_LICENSE_STORE_ID` so tests can use the fixtures'.
    #[env("KOEL_LICENSE_STORE_ID", default = 62_685)]
    pub license_store_id: i64,
    /// The lyrics services to try, in order, lowercased.
    #[env(with = lyrics_services)]
    pub lyrics_services: Vec<String>,
    #[env("IGNORE_DOT_FILES", default = true)]
    pub ignore_dot_files: bool,
    #[env("BACKUP_ON_DELETE", default = true)]
    pub backup_on_delete: bool,
    #[env("SYNC_LOG_LEVEL", default = "error")]
    pub sync_log_level: String,
    /// How many scan logs to keep; 0 keeps them all.
    #[env(with = scan_log_max_files)]
    pub scan_log_max_files: usize,
    /// The role SSO gives new users: `admin`, `manager`, `user`, or `guest`.
    #[env(with = sso_default_role)]
    pub sso_default_role: String,
    /// The hostnames koel answers to; empty allows any. A `*.` prefix allows subdomains.
    #[env("TRUSTED_HOSTS", separator = ",")]
    pub trusted_hosts: Vec<String>,
    /// The proxies whose `X-Forwarded-*` headers koel trusts.
    #[env("TRUSTED_PROXIES", default = "PRIVATE_SUBNETS")]
    pub trusted_proxies: String,
    #[env("FORCE_HTTPS", default = false)]
    pub force_https: bool,
    /// laravel/passkeys' `user_handle_secret`, which keys passkey user handles; `APP_KEY` without it.
    #[env("PASSKEYS_USER_HANDLE_SECRET")]
    pub passkeys_user_handle_secret: Option<String>,
    /// The PHP app that answers every route Rust doesn't serve yet (`http::proxy`). Not a PHP
    /// setting: it goes away with the PHP app at cutover.
    #[env("KOEL_LEGACY_URL", default = "http://127.0.0.1:8100")]
    pub legacy_url: String,
}

/// The `images` disk of config/filesystems.php, as far as building image URLs needs it.
#[derive(Clone, Debug, Section)]
pub struct ImageStorage {
    /// `local`, or `s3` to keep images on S3 or an S3-compatible service.
    #[env("IMAGE_STORAGE_DRIVER", default = "local")]
    pub driver: String,
    /// The public URL images are served from. Without it, koel serves them itself.
    #[env("IMAGE_STORAGE_URL")]
    pub url: Option<String>,
    /// The key prefix on a remote disk: `IMAGE_STORAGE_DIR` without surrounding slashes, and empty
    /// when it isn't set (unlike [`Koel::image_storage_dir`], which defaults to `storage/images`).
    #[env(with = image_storage_prefix)]
    pub prefix: String,
}

/// The audio MIME types koel accepts, each with its file extensions: config/koel.php's
/// `streaming.supported_mime_types`.
pub const SUPPORTED_MIME_TYPES: &[(&str, &[&str])] = &[
    // Lossy formats
    ("audio/mpeg", &["mp3"]),
    ("audio/mp4", &["mp4", "m4a"]),
    ("audio/aac", &["aac"]),
    ("audio/ogg", &["ogg"]),
    ("audio/vorbis", &["ogg"]),
    ("audio/opus", &["opus"]),
    ("audio/flac", &["flac", "fla"]),
    ("audio/x-flac", &["flac", "fla"]),
    ("audio/amr", &["amr"]),
    ("audio/ac3", &["ac3"]),
    ("audio/dts", &["dts"]),
    ("audio/vnd.rn-realaudio", &["ra", "rm"]),
    ("audio/x-ms-wma", &["wma"]),
    ("video/x-ms-asf", &["wma"]),
    ("audio/basic", &["au"]),
    // Lossless and other audio formats
    ("audio/vnd.wave", &["wav"]),
    ("audio/x-wav", &["wav"]),
    ("audio/aiff", &["aif", "aiff", "aifc"]),
    ("audio/x-aiff", &["aif", "aiff", "aifc"]),
    ("audio/x-m4a", &["mp4"]),
    ("audio/x-matroska", &["mka"]),
    ("audio/webm", &["webm"]),
    ("audio/x-ape", &["ape"]),
    ("audio/tta", &["tta"]),
    ("audio/x-wavpack", &["wv", "wvc"]),
    ("audio/x-optimfrog", &["ofr", "ofs"]),
    ("audio/x-shorten", &["shn"]),
    ("audio/x-lpac", &["lpac"]),
    ("audio/x-dsd", &["dsf", "dff"]),
    ("audio/x-speex", &["spx"]),
    ("audio/x-dss", &["dss"]),
    ("audio/x-audible", &["aa"]),
    ("audio/x-twinvq", &["vqf"]),
    ("audio/vqf", &["vqf"]),
    ("audio/x-musepack", &["mpc", "mp+"]),
    ("audio/x-monkeys-audio", &["ape"]),
    ("audio/x-voc", &["voc"]),
];

#[derive(Clone, Debug, Section)]
pub struct Scan {
    /// How long a scan started from the browser may run.
    #[env("APP_MAX_SCAN_TIME", seconds, default = 600)]
    pub timeout: ExactDuration,
    #[env("MEMORY_LIMIT")]
    pub memory_limit: Option<String>,
    #[env("SCAN_JOBS", default = 4)]
    pub jobs: u32,
    #[env("ANALYZE_AUDIO_ON_SCAN", default = false)]
    pub analyze_audio: bool,
    #[env("AUDIO_ANALYSIS_QUEUE")]
    pub analysis_queue: Option<String>,
}

#[derive(Clone, Debug, Section)]
pub struct Streaming {
    #[env("TRANSCODE_BIT_RATE", "OUTPUT_BIT_RATE", default = 128)]
    pub bitrate: u32,
    #[env("TRANSCODE_AAC_FAST", default = true)]
    pub aac_fast: bool,
    #[env("STREAMING_METHOD")]
    pub method: Option<String>,
    /// `FFMPEG_PATH`, or the `ffmpeg` found on `PATH`.
    #[env(with = ffmpeg_path)]
    pub ffmpeg_path: Option<PathBuf>,
    #[env("TRANSCODE_FLAC", default = true)]
    pub transcode_flac: bool,
    #[env("TRANSCODE_ON_SCAN", default = false)]
    pub transcode_on_scan: bool,
    #[env("PREVIEWS_ON_SCAN", default = false)]
    pub previews_on_scan: bool,
    /// How long a transcode may take, in seconds. Negative values count as 0.
    #[env(with = transcode_timeout)]
    pub transcode_timeout: u64,
}

#[derive(Clone, Debug, Section)]
pub struct ProxyAuth {
    #[env("PROXY_AUTH_ENABLED", default = false)]
    pub enabled: bool,
    #[env("PROXY_AUTH_USER_HEADER", default = "remote-user")]
    pub user_header: String,
    #[env("PROXY_AUTH_PREFERRED_NAME_HEADER", default = "remote-preferred-name")]
    pub preferred_name_header: String,
    #[env("PROXY_AUTH_ALLOW_LIST", separator = ",")]
    pub allow_list: Vec<String>,
}

fn artifacts_path(env: &Env) -> Option<PathBuf> {
    Some(
        env.get("ARTIFACTS_PATH")
            .unwrap_or_else(|| std::env::temp_dir().join("koel")),
    )
}

fn presigned_upload_max_size(env: &Env) -> Option<u64> {
    Some(env.get::<u64>("PRESIGNED_UPLOAD_MAX_SIZE").unwrap_or(2048) * 1024 * 1024)
}

fn lyrics_services(env: &Env) -> Option<Vec<String>> {
    let services = env
        .get::<String>("LYRICS_SERVICES")
        .unwrap_or_else(|| "genius,azlyrics,musixmatch,lrclib".into())
        .to_lowercase()
        .replace(' ', "");

    Some(
        services
            .split(',')
            .filter(|service| !service.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

fn sso_default_role(env: &Env) -> Option<String> {
    let role = env.get::<String>("SSO_DEFAULT_ROLE").unwrap_or_default().to_lowercase();

    Some(match role.as_str() {
        "admin" | "manager" | "user" | "guest" => role,
        _ => "user".into(),
    })
}

fn image_storage_prefix(env: &Env) -> Option<String> {
    Some(
        env.get::<String>("IMAGE_STORAGE_DIR")
            .unwrap_or_default()
            .trim_matches('/')
            .to_owned(),
    )
}

fn ffmpeg_path(env: &Env) -> Option<PathBuf> {
    env.get("FFMPEG_PATH").or_else(crate::helpers::find_ffmpeg_path)
}

/// `SCAN_LOG_MAX_FILES` as `WriteScanLog` reads it with `FILTER_VALIDATE_INT` and a minimum of
/// 0: anything else, such as an empty value, a word or a negative number, keeps 30.
fn scan_log_max_files(env: &Env) -> Option<usize> {
    let value = env.get::<String>("SCAN_LOG_MAX_FILES").unwrap_or_default();
    let digits = value.trim().strip_prefix('+').unwrap_or(value.trim());
    let octal_looking = digits.len() > 1 && digits.starts_with('0');

    Some(
        digits
            .parse()
            .ok()
            .filter(|_| !octal_looking && digits.bytes().all(|byte| byte.is_ascii_digit()))
            .unwrap_or(30),
    )
}

fn transcode_timeout(env: &Env) -> Option<u64> {
    Some(env.get::<i64>("TRANSCODE_TIMEOUT").unwrap_or(300).max(0).unsigned_abs())
}
