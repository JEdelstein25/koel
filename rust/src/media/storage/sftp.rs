//! app/Services/SongStorages/SftpStorage on the `sftp` disk, which speaks SFTP itself the way
//! league/flysystem-sftp-v3 (phpseclib) does for PHP.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use russh::client::{self, Handle};
use russh::keys::{PrivateKeyWithHashAlg, PublicKeyOrCertificate, decode_secret_key};
use russh_sftp::client::SftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use tokio::io::AsyncWriteExt as _;
use tokio::sync::OnceCell;

use super::remote::{RemoteDisk, RemoteDiskStorage};
use crate::config::filesystems::SftpDisk as Config;
use crate::enums::SongStorageType;

/// SFTP song storage: `sftp://<path>`, under `SFTP_ROOT`.
pub type SftpStorage = RemoteDiskStorage<SftpDisk>;

impl SftpStorage {
    /// The storage on the configured `sftp` disk.
    pub fn new() -> Self {
        Self::on(SftpDisk::new(laravel::config().section::<Config>().clone()))
    }
}

impl Default for SftpStorage {
    fn default() -> Self {
        Self::new()
    }
}

/// phpseclib's connection timeout (the disk's `timeout`, 10 seconds by default).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The modes Flysystem's `PortableVisibilityConverter` gives files and directories.
const PUBLIC_FILE: u32 = 0o644;
const PRIVATE_FILE: u32 = 0o600;
const PRIVATE_DIRECTORY: u32 = 0o700;

/// One SFTP server; it connects on first use and keeps the connection, as PHP's adapter does.
pub struct SftpDisk {
    config: Config,
    connection: OnceCell<Connection>,
}

struct Connection {
    // Dropping the handle closes the session.
    _ssh: Handle<AcceptAnyHostKey>,
    sftp: SftpSession,
}

/// koel's disk sets no `hostFingerprint`, so phpseclib accepts any host key.
struct AcceptAnyHostKey;

impl client::Handler for AcceptAnyHostKey {
    type Error = russh::Error;

    async fn check_server_key(&mut self, _: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

impl SftpDisk {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            connection: OnceCell::new(),
        }
    }

    async fn sftp(&self) -> laravel::Result<&SftpSession> {
        let connection = self.connection.get_or_try_init(|| self.connect()).await?;

        Ok(&connection.sftp)
    }

    async fn connect(&self) -> laravel::Result<Connection> {
        let Config { host, port, .. } = &self.config;
        let unable = |reason: String| laravel::Error::msg(format!("Unable to connect to host: {host}. {reason}"));

        let mut ssh = tokio::time::timeout(
            CONNECT_TIMEOUT,
            client::connect(
                Arc::new(client::Config::default()),
                (host.as_str(), *port),
                AcceptAnyHostKey,
            ),
        )
        .await
        .map_err(|_| unable("Timed out.".into()))?
        .map_err(|error| unable(error.to_string()))?;

        self.authenticate(&mut ssh).await?;

        let channel = ssh.channel_open_session().await?;
        channel.request_subsystem(true, "sftp").await?;
        let sftp = SftpSession::new(channel.into_stream()).await?;

        Ok(Connection { _ssh: ssh, sftp })
    }

    /// `SftpConnectionProvider::authenticate`: the private key when there is one, then the
    /// password; otherwise the password.
    async fn authenticate(&self, ssh: &mut Handle<AcceptAnyHostKey>) -> laravel::Result<()> {
        let Config {
            username,
            password,
            private_key,
            passphrase,
            ..
        } = &self.config;

        if let Some(private_key) = private_key {
            let contents = if Path::new(private_key).is_file() {
                std::fs::read_to_string(private_key)?
            } else {
                private_key.clone()
            };
            let key = decode_secret_key(&contents, passphrase.as_deref())
                .map_err(|error| laravel::Error::msg(format!("Unable to load private key. {error}")))?;
            let hash = ssh.best_supported_rsa_hash().await?.flatten();

            if ssh
                .authenticate_publickey(username, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
                .await?
                .success()
                || ssh.authenticate_password(username, password).await?.success()
            {
                return Ok(());
            }

            return Err(laravel::Error::msg("Unable to authenticate using a private key."));
        }

        if ssh.authenticate_password(username, password).await?.success() {
            return Ok(());
        }

        Err(laravel::Error::msg("Unable to authenticate using a password."))
    }

    /// `PathPrefixer::prefixPath` with the disk's root.
    fn location(&self, path: &str) -> String {
        let path = path.trim_start_matches(['/', '\\']);

        if self.config.root.is_empty() {
            path.to_owned()
        } else {
            format!("{}/{path}", self.config.root)
        }
    }

    /// `ensureParentDirectoryExists`: creates the missing directories above `path`, private.
    async fn ensure_parent_directory(&self, path: &str) -> laravel::Result<()> {
        let Some((parent, _)) = path.rsplit_once('/') else {
            return Ok(());
        };
        let sftp = self.sftp().await?;
        let location = self.location(parent);

        if is_dir(sftp, &location).await {
            return Ok(());
        }

        let mut directory = String::new();
        for part in location.split('/') {
            if !directory.is_empty() || location.starts_with('/') {
                directory.push('/');
            }
            directory.push_str(part);

            if part.is_empty() || is_dir(sftp, &directory).await {
                continue;
            }

            sftp.create_dir(directory.clone()).await?;
            sftp.set_metadata(directory.clone(), with_permissions(PRIVATE_DIRECTORY))
                .await?;
        }

        Ok(())
    }

    async fn write_from(
        &self,
        path: &str,
        mut source: impl tokio::io::AsyncRead + Unpin + Send,
    ) -> laravel::Result<()> {
        self.ensure_parent_directory(path).await?;

        let mut file = self
            .sftp()
            .await?
            .open_with_flags(
                self.location(path),
                OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE,
            )
            .await?;
        tokio::io::copy(&mut source, &mut file).await?;
        file.shutdown().await?;

        Ok(())
    }
}

#[async_trait]
impl RemoteDisk for SftpDisk {
    fn name(&self) -> &'static str {
        "sftp"
    }

    fn storage_type(&self) -> SongStorageType {
        SongStorageType::Sftp
    }

    async fn put(&self, path: &str, contents: Vec<u8>) -> laravel::Result<()> {
        self.write_from(path, contents.as_slice()).await
    }

    /// Streams the file.
    async fn put_file(&self, path: &str, local_path: &Path) -> laravel::Result<()> {
        self.write_from(path, tokio::fs::File::open(local_path).await?).await
    }

    async fn read_to(&self, path: &str, local_path: &Path) -> laravel::Result<()> {
        let mut remote = self.sftp().await?.open(self.location(path)).await?;
        let mut local = tokio::fs::File::create(local_path).await?;
        tokio::io::copy(&mut remote, &mut local).await?;
        local.flush().await?;

        Ok(())
    }

    /// phpseclib's `delete` reports failures only by returning false, which the adapter ignores, so
    /// a server's refusal (such as a missing file) is logged, not raised.
    async fn delete(&self, path: &str) -> laravel::Result<()> {
        match self.sftp().await?.remove_file(self.location(path)).await {
            Ok(()) => Ok(()),
            Err(SftpError::Status(status)) => {
                if status.status_code != StatusCode::NoSuchFile {
                    tracing::warn!(path, error = %status.error_message, "The SFTP server didn't delete the file.");
                }

                Ok(())
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Flysystem's SFTP copy: reads the file and writes it anew, giving the copy the source's
    /// visibility (0600 stays private; any other mode becomes 0644).
    async fn copy(&self, from: &str, to: &str) -> laravel::Result<()> {
        let sftp = self.sftp().await?;
        let source = self.location(from);
        let mode = sftp.metadata(source.clone()).await?.permissions.unwrap_or_default() & 0o777;

        self.write_from(to, sftp.open(source).await?).await?;

        let visibility = if mode == PRIVATE_FILE {
            PRIVATE_FILE
        } else {
            PUBLIC_FILE
        };
        sftp.set_metadata(self.location(to), with_permissions(visibility))
            .await?;

        Ok(())
    }

    /// `None` for a path the server can't stat, or a directory.
    async fn size(&self, path: &str) -> laravel::Result<Option<u64>> {
        match self.sftp().await?.metadata(self.location(path)).await {
            Ok(attributes) if attributes.is_dir() => Ok(None),
            Ok(attributes) => Ok(Some(attributes.len())),
            Err(SftpError::Status(_)) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

async fn is_dir(sftp: &SftpSession, location: &str) -> bool {
    sftp.metadata(location.to_owned())
        .await
        .is_ok_and(|attributes| attributes.is_dir())
}

fn with_permissions(mode: u32) -> FileAttributes {
    FileAttributes {
        permissions: Some(mode),
        ..FileAttributes::empty()
    }
}
