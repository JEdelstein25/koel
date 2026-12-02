use std::path::PathBuf;

use laravel::config::filesystems::{DiskConfig, Filesystems, LocalDisk, S3Disk};
use laravel::config::{self, Env, Section};

use crate::media::image::storage::DISK as IMAGES;

/// Laravel Rust's disks plus koel's `images` disk of config/filesystems.php, and its `s3` disk
/// (where S3 song storage keeps files) read from PHP's keys.
#[config::section]
fn filesystems(env: &Env) -> Filesystems {
    let mut filesystems = Filesystems::from_env(env);
    // Laravel Rust serves its `public` disk at `/storage` and answers 404 for files it lacks there.
    // koel's `/storage` is PHP's `public/storage` (album covers, avatars), so it must reach PHP.
    filesystems.add_disk("public", LocalDisk::new("storage/app/public"));
    filesystems.add_disk(IMAGES, images(env));
    filesystems.add_disk("s3", s3(env, env.get("AWS_BUCKET").unwrap_or_default()));

    filesystems
}

/// The `images` disk: `IMAGE_STORAGE_DIR` (default `storage/images`) in the repository's `public`
/// directory, the same files PHP reads and writes, unless `IMAGE_STORAGE_DRIVER` names another
/// driver, which keeps them in a bucket (`IMAGE_STORAGE_BUCKET` or `AWS_BUCKET`). A bucket has no
/// root, so `ImageStorage` puts `IMAGE_STORAGE_DIR` in front of each key itself, as PHP's disk
/// `root` does.
fn images(env: &Env) -> DiskConfig {
    let driver = env
        .get::<String>("IMAGE_STORAGE_DRIVER")
        .unwrap_or_else(|| "local".into());

    if driver == "local" {
        let base_path = env.get::<PathBuf>("APP_BASE_PATH").unwrap_or_else(|| ".".into());
        let directory = env
            .get::<String>("IMAGE_STORAGE_DIR")
            .unwrap_or_else(|| "storage/images".into());

        // Joined as PHP's `public_path()` joins: a leading slash doesn't make it absolute...
        let root = crate::helpers::public_directory(&base_path).join(directory.trim_start_matches('/'));

        return LocalDisk::new(root).into();
    }

    let mut disk = s3(
        env,
        env.get::<String>("IMAGE_STORAGE_BUCKET")
            .or_else(|| env.get("AWS_BUCKET"))
            .unwrap_or_default(),
    );
    disk.public_url = env.get("IMAGE_STORAGE_URL");

    disk.into()
}

/// A bucket on config/filesystems.php's `s3` connection: `AWS_REGION` (default `us-east-1`; Laravel
/// Rust's own `s3` disk reads `AWS_DEFAULT_REGION`), `AWS_ENDPOINT`, `AWS_USE_PATH_STYLE_ENDPOINT`,
/// `AWS_URL` and the access keys with `AWS_SESSION_TOKEN`. Without keys, the bucket is reached with
/// the AWS SDK's default credential chain (profiles, web identity, container and instance roles).
fn s3(env: &Env, bucket: String) -> S3Disk {
    let mut disk = S3Disk::new(
        bucket,
        env.get::<String>("AWS_REGION").unwrap_or_else(|| "us-east-1".into()),
    );
    disk.endpoint = env.get("AWS_ENDPOINT");
    disk.path_style = env.get("AWS_USE_PATH_STYLE_ENDPOINT").unwrap_or(false);
    disk.public_url = env.get("AWS_URL");
    if let (Some(key), Some(secret)) = (
        env.get::<String>("AWS_ACCESS_KEY_ID"),
        env.get::<String>("AWS_SECRET_ACCESS_KEY"),
    ) {
        disk = disk.credentials(key, secret);
        if let Some(credentials) = &mut disk.credentials {
            credentials.session_token = env.get("AWS_SESSION_TOKEN");
        }
    }

    disk
}

/// config/filesystems.php's `sftp` disk, where SFTP song storage keeps files. Laravel Rust has no
/// SFTP driver, so `app::media::storage` connects itself.
#[derive(Clone, Debug, Section)]
pub struct SftpDisk {
    #[env("SFTP_HOST", default = "")]
    pub host: String,
    /// Not in PHP's config, whose disk always connects on 22; Rust reads it so a server on another
    /// port (such as the orb's and CI's test server on 2022) works without a redirect.
    #[env("SFTP_PORT", default = 22)]
    pub port: u16,
    /// `SFTP_ROOT` without trailing slashes; empty means the login directory.
    #[env(with = sftp_root)]
    pub root: String,
    #[env("SFTP_USERNAME", default = "")]
    pub username: String,
    #[env("SFTP_PASSWORD", default = "")]
    pub password: String,
    /// A private key's contents, or the path of a file holding it.
    #[env("SFTP_PRIVATE_KEY")]
    pub private_key: Option<String>,
    #[env("SFTP_PASSPHRASE")]
    pub passphrase: Option<String>,
}

fn sftp_root(env: &Env) -> Option<String> {
    Some(
        env.get::<String>("SFTP_ROOT")
            .unwrap_or_default()
            .trim_end_matches(['/', '\\'])
            .to_owned(),
    )
}

/// config/filesystems.php's `webdav` disk.
#[derive(Clone, Debug, Section)]
pub struct WebDavDisk {
    /// `WEBDAV_BASE_URL`, trimmed, ending in a slash.
    #[env(with = webdav_base_uri)]
    pub base_uri: String,
    #[env("WEBDAV_USERNAME", default = "")]
    pub username: String,
    #[env("WEBDAV_PASSWORD", default = "")]
    pub password: String,
    /// `WEBDAV_PATH_PREFIX` without leading or trailing slashes.
    #[env(with = webdav_path_prefix)]
    pub path_prefix: String,
}

fn webdav_base_uri(env: &Env) -> Option<String> {
    let base = env.get::<String>("WEBDAV_BASE_URL").unwrap_or_default();
    let base = base.trim();

    Some(if base.ends_with('/') {
        base.to_owned()
    } else {
        format!("{base}/")
    })
}

fn webdav_path_prefix(env: &Env) -> Option<String> {
    Some(
        env.get::<String>("WEBDAV_PATH_PREFIX")
            .unwrap_or_default()
            .trim()
            .trim_matches('/')
            .to_owned(),
    )
}

/// config/filesystems.php's `dropbox` disk.
#[derive(Clone, Debug, Section)]
pub struct DropboxDisk {
    #[env("DROPBOX_APP_KEY", default = "")]
    pub app_key: String,
    #[env("DROPBOX_APP_SECRET", default = "")]
    pub app_secret: String,
    #[env("DROPBOX_REFRESH_TOKEN", default = "")]
    pub refresh_token: String,
}
