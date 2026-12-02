//! koel's own settings: config/koel.php, plus `TRUSTED_HOSTS` (config/app.php) and
//! `TRUSTED_PROXIES` (config/trustedproxy.php). Third-party integrations are read by the sections
//! that use them.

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
    #[env("ALLOW_DOWNLOAD", default = true)]
    pub allow_download: bool,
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
    /// The lyrics services to try, in order, lowercased.
    #[env(with = lyrics_services)]
    pub lyrics_services: Vec<String>,
    #[env("IGNORE_DOT_FILES", default = true)]
    pub ignore_dot_files: bool,
    #[env("BACKUP_ON_DELETE", default = true)]
    pub backup_on_delete: bool,
    #[env("SYNC_LOG_LEVEL", default = "error")]
    pub sync_log_level: String,
    #[env("SCAN_LOG_MAX_FILES", default = 30)]
    pub scan_log_max_files: u32,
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
}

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

fn ffmpeg_path(env: &Env) -> Option<PathBuf> {
    env.get("FFMPEG_PATH").or_else(|| {
        use std::os::unix::fs::PermissionsExt;

        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|directory| directory.join("ffmpeg"))
            .find(|path| {
                path.metadata()
                    .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
            })
    })
}

fn transcode_timeout(env: &Env) -> Option<u64> {
    Some(env.get::<i64>("TRANSCODE_TIMEOUT").unwrap_or(300).max(0).unsigned_abs())
}
