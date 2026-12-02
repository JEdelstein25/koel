use std::path::PathBuf;

use laravel::config::filesystems::{DiskConfig, Filesystems, LocalDisk, S3Disk};
use laravel::config::{self, Env};

use crate::media::image::storage::DISK as IMAGES;

/// Laravel Rust's disks plus koel's `images` disk of config/filesystems.php, and its `s3` disk
/// (where S3 song storage keeps files) read from PHP's keys.
#[config::section]
fn filesystems(env: &Env) -> Filesystems {
    let mut filesystems = Filesystems::from_env(env);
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
