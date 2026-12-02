//! app/Services/SongStorages/DropboxStorage: songs in the Dropbox app folder of the account whose
//! refresh token koel holds, located as `dropbox://<key>`. It calls the Dropbox HTTP API the way
//! spatie/dropbox-api and spatie/flysystem-dropbox do for PHP. Dropbox itself matches paths without
//! regard to case.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use futures_util::TryStreamExt as _;
use laravel::cache;
use laravel::http::client::{self, PendingRequest, Response};
use laravel::prelude::*;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::OnceCell;

use super::{CloudStorage, SongStorage, UploadReference, generate_storage_key, php_basename, temporary_local_path};
use crate::config::filesystems::DropboxDisk as Config;
use crate::enums::SongStorageType;
use crate::models::User;

/// Where the access token is cached, as in PHP (in Rust's own cache).
pub const ACCESS_TOKEN_CACHE_KEY: &str = "dropbox_access_token";
pub const TOKEN_URL: &str = "https://api.dropboxapi.com/oauth2/token";
const API_URL: &str = "https://api.dropboxapi.com/2/";
const CONTENT_URL: &str = "https://content.dropboxapi.com/2/";
const LOCATION_PREFIX: &str = "dropbox://";

/// Files larger than this go up in an upload session (spatie's `MAX_CHUNK_SIZE`).
const MAX_SINGLE_UPLOAD: u64 = 150 * 1024 * 1024;
/// How much of a file each upload session request carries. spatie sends 150 MiB per request; the
/// stored file is the same either way, and this keeps less of it in memory.
const SESSION_CHUNK_SIZE: usize = 8 * 1024 * 1024;

/// A Dropbox API call Dropbox refused with 400 or 409: spatie's `BadRequest`.
#[derive(Debug)]
pub struct BadRequest(pub String);

impl std::fmt::Display for BadRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BadRequest {}

pub struct DropboxStorage {
    config: Config,
    access_token: OnceCell<String>,
}

impl DropboxStorage {
    /// The storage on the configured `dropbox` disk. Its access token is fetched on first use.
    pub fn new() -> Self {
        Self::with_config(laravel::config().section::<Config>().clone())
    }

    /// The storage on the Dropbox app and account `config` names.
    pub fn with_config(config: Config) -> Self {
        Self {
            config,
            access_token: OnceCell::new(),
        }
    }

    /// `maybeRefreshAccessToken`: the cached access token, or a new one from the refresh token,
    /// cached for its lifetime less 60 seconds.
    async fn access_token(&self) -> laravel::Result<&str> {
        let token = self
            .access_token
            .get_or_try_init(|| async {
                if let Some(token) = cache::get::<String>(ACCESS_TOKEN_CACHE_KEY).await? {
                    return Ok::<_, laravel::Error>(token);
                }

                let response = client::post(TOKEN_URL)
                    .basic_auth(&self.config.app_key, &self.config.app_secret)
                    .form([
                        ("refresh_token", self.config.refresh_token.as_str()),
                        ("grant_type", "refresh_token"),
                    ])
                    .send()
                    .await?;
                let body: Value = response.json().unwrap_or_default();
                let token = body["access_token"]
                    .as_str()
                    .ok_or_else(|| laravel::Error::msg("Dropbox didn't return an access token."))?
                    .to_owned();
                let lifetime = body["expires_in"].as_i64().unwrap_or_default() - 60;

                cache::put(ACCESS_TOKEN_CACHE_KEY, &token, lifetime.seconds()).await?;

                Ok(token)
            })
            .await?;

        Ok(token)
    }

    async fn post(&self, url: String) -> laravel::Result<PendingRequest> {
        Ok(client::post(url).token(self.access_token().await?))
    }

    /// An RPC endpoint (`rpcEndpointRequest`): JSON in, JSON out.
    async fn rpc(&self, endpoint: &str, parameters: Value) -> laravel::Result<Value> {
        let response = self
            .post(format!("{API_URL}{endpoint}"))
            .await?
            .json(parameters)
            .send()
            .await?;

        Ok(checked(response)?.json().unwrap_or_default())
    }

    /// A content endpoint (`contentEndpointRequest`): the arguments in `Dropbox-API-Arg`, the bytes
    /// as the body.
    async fn content(
        &self,
        endpoint: &str,
        arguments: Value,
        body: impl FnOnce(PendingRequest) -> PendingRequest,
    ) -> laravel::Result<Value> {
        let request = self
            .post(format!("{CONTENT_URL}{endpoint}"))
            .await?
            .header("Dropbox-API-Arg", ascii_json(&arguments))
            .timeout(0.seconds());
        let response = body(request).send().await?;

        Ok(checked(response)?.json().unwrap_or_default())
    }

    /// `uploadChunked`: a session for files too large for one request.
    async fn upload_in_session(&self, path: String, local_path: &Path) -> laravel::Result<()> {
        let mut file = tokio::fs::File::open(local_path).await?;
        let mut offset = 0u64;
        let mut session_id: Option<String> = None;

        loop {
            let mut chunk = Vec::with_capacity(SESSION_CHUNK_SIZE);
            (&mut file)
                .take(SESSION_CHUNK_SIZE as u64)
                .read_to_end(&mut chunk)
                .await?;
            let read = chunk.len() as u64;

            if let Some(id) = &session_id {
                if read == 0 {
                    break;
                }
                let arguments = json!({"cursor": {"session_id": id, "offset": offset}, "close": false});
                self.content("files/upload_session/append_v2", arguments, |request| {
                    request.body(chunk, "application/octet-stream")
                })
                .await?;
            } else {
                let started = self
                    .content("files/upload_session/start", json!({"close": false}), |request| {
                        request.body(chunk, "application/octet-stream")
                    })
                    .await?;
                session_id = Some(started["session_id"].as_str().unwrap_or_default().to_owned());
            }

            offset += read;
        }

        let arguments = json!({
            "cursor": {"session_id": session_id, "offset": offset},
            "commit": {"path": path, "mode": "overwrite", "autorename": false, "mute": false},
        });
        self.content("files/upload_session/finish", arguments, |request| {
            request.body(Vec::new(), "application/octet-stream")
        })
        .await?;

        Ok(())
    }
}

impl Default for DropboxStorage {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl SongStorage for DropboxStorage {
    fn storage_type(&self) -> SongStorageType {
        SongStorageType::Dropbox
    }

    async fn store_uploaded_file(
        &self,
        uploaded_file_path: &Path,
        uploader: &User,
    ) -> laravel::Result<UploadReference> {
        let name = php_basename(&uploaded_file_path.to_string_lossy()).to_owned();
        let key = generate_storage_key(&name, uploader);
        self.upload_to_storage(&key, uploaded_file_path).await?;

        Ok(UploadReference {
            location: format!("{LOCATION_PREFIX}{key}"),
            local_path: uploaded_file_path.to_owned(),
            original_file_name: name,
        })
    }

    async fn undo_upload(&self, reference: &UploadReference) -> laravel::Result<()> {
        let _ = std::fs::remove_file(&reference.local_path);

        self.delete_file_with_key(key_from_location(&reference.location), false)
            .await
    }

    async fn delete(&self, location: &str, backup: bool) -> laravel::Result<()> {
        self.delete_file_with_key(location, backup).await
    }

    async fn test_setup(&self) -> laravel::Result<()> {
        self.content(
            "files/upload",
            json!({"path": dropbox_path("test.txt"), "mode": "overwrite", "autorename": false}),
            |request| request.body("Koel test file.", "application/octet-stream"),
        )
        .await?;
        self.rpc("files/delete", json!({"path": dropbox_path("test.txt")}))
            .await?;

        Ok(())
    }

    async fn local_path(&self, location: &str) -> laravel::Result<PathBuf> {
        self.copy_to_local(key_from_location(location)).await
    }

    /// `None` when Dropbox refuses (such as a missing file).
    async fn file_size(&self, path: &str) -> laravel::Result<Option<u64>> {
        match self
            .rpc("files/get_metadata", json!({"path": dropbox_path(path)}))
            .await
        {
            Ok(metadata) => Ok(metadata["size"].as_u64()),
            Err(error) if error.is::<BadRequest>() => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn as_cloud(&self) -> Option<&dyn CloudStorage> {
        Some(self)
    }
}

#[async_trait]
impl CloudStorage for DropboxStorage {
    async fn upload_to_storage(&self, key: &str, path: &Path) -> laravel::Result<()> {
        let size = tokio::fs::metadata(path).await?.len();

        if size > MAX_SINGLE_UPLOAD {
            return self.upload_in_session(dropbox_path(key), path).await;
        }

        let arguments = json!({"path": dropbox_path(key), "mode": "overwrite", "autorename": false});
        self.content("files/upload", arguments, |request| {
            request.body_file(path, "application/octet-stream")
        })
        .await?;

        Ok(())
    }

    /// A temporary link, which Dropbox keeps valid for four hours.
    async fn presigned_url(&self, key: &str) -> laravel::Result<String> {
        let body = self
            .rpc("files/get_temporary_link", json!({"path": dropbox_path(key)}))
            .await?;

        Ok(body["link"].as_str().unwrap_or_default().to_owned())
    }

    /// Copies the file to `backup/<key>.bak` first when `backup` (a failed copy is logged and the
    /// file deleted anyway).
    async fn delete_file_with_key(&self, key: &str, backup: bool) -> laravel::Result<()> {
        if backup {
            let parameters =
                json!({"from_path": dropbox_path(key), "to_path": dropbox_path(&format!("backup/{key}.bak"))});

            if let Err(error) = self.rpc("files/copy_v2", parameters).await {
                tracing::error!(key, error = %error, "Failed to backup file.");
            }
        }

        self.rpc("files/delete", json!({"path": dropbox_path(key)})).await?;

        Ok(())
    }

    /// Downloads the file's temporary link into a new temporary file, as PHP's `CloudStorage` does.
    async fn copy_to_local(&self, key: &str) -> laravel::Result<PathBuf> {
        let url = self.presigned_url(key).await?;
        let local_path = temporary_local_path(key)?;

        let copied: laravel::Result<()> = async {
            let response = client::get(url).timeout(0.seconds()).stream().await?;
            if !response.successful() {
                return Err(laravel::Error::msg(format!(
                    "Failed to download {key}: {}",
                    response.status()
                )));
            }

            let mut file = tokio::fs::File::create(&local_path).await?;
            let mut chunks = std::pin::pin!(response.chunks());
            while let Some(chunk) = chunks.try_next().await? {
                file.write_all(&chunk).await?;
            }
            file.flush().await?;

            Ok(())
        }
        .await;

        if let Err(error) = copied {
            let _ = std::fs::remove_file(&local_path);

            return Err(error);
        }

        Ok(local_path)
    }
}

/// `Str::after($location, 'dropbox://')`.
fn key_from_location(location: &str) -> &str {
    location
        .find(LOCATION_PREFIX)
        .map_or(location, |at| &location[at + LOCATION_PREFIX.len()..])
}

/// spatie's `normalizePath`: `/` plus the path without surrounding slashes (empty for the root);
/// `id:`, `rev:` and `ns:` references go as they are.
fn dropbox_path(path: &str) -> String {
    if path.starts_with("id:") || path.starts_with("rev:") || path.starts_with("ns:") {
        return path.to_owned();
    }

    let trimmed = path.trim_matches('/');

    if trimmed.is_empty() {
        String::new()
    } else {
        format!("/{trimmed}")
    }
}

/// Fails with [`BadRequest`] for 400 and 409, and with the status for any other failure.
fn checked(response: Response) -> laravel::Result<Response> {
    match response.status().as_u16() {
        400 | 409 => Err(BadRequest(response.text().into_owned()).into()),
        _ if response.failed() => Err(laravel::Error::msg(format!(
            "Dropbox answered {}: {}",
            response.status(),
            response.text()
        ))),
        _ => Ok(response),
    }
}

/// JSON for a header, with every character outside ASCII (and DEL) escaped as `\uXXXX`, as
/// `json_encode` does and Dropbox requires.
fn ascii_json(value: &Value) -> String {
    let mut out = String::new();

    for character in value.to_string().chars() {
        if character.is_ascii() && character != '\u{7f}' {
            out.push(character);
        } else {
            let mut units = [0u16; 2];
            for unit in character.encode_utf16(&mut units) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }

    out
}
