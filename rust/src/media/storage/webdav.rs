//! app/Services/SongStorages/WebDAVStorage on the `webdav` disk, which speaks WebDAV over HTTP the
//! way league/flysystem-webdav (sabre/dav's client) does for PHP.

use std::path::Path;

use async_trait::async_trait;
use futures_util::TryStreamExt as _;
use laravel::http::Method;
use laravel::http::client::{self, PendingRequest, Response};
use laravel::prelude::*;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use tokio::io::AsyncWriteExt as _;

use super::remote::{RemoteDisk, RemoteDiskStorage};
use crate::config::filesystems::WebDavDisk as Config;
use crate::enums::SongStorageType;

/// WebDAV song storage: `webdav://<path>`, under `WEBDAV_PATH_PREFIX`.
pub type WebDavStorage = RemoteDiskStorage<WebDavDisk>;

impl WebDavStorage {
    /// The storage on the configured `webdav` disk.
    pub fn new() -> Self {
        Self::on(WebDavDisk::new(laravel::config().section::<Config>().clone()))
    }
}

impl Default for WebDavStorage {
    fn default() -> Self {
        Self::new()
    }
}

/// What PHP's `rawurlencode` leaves alone.
const RAW_URL_ENCODE: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');

/// One WebDAV server.
pub struct WebDavDisk {
    config: Config,
}

impl WebDavDisk {
    pub fn new(config: Config) -> Self {
        Self { config }
    }

    /// `PathPrefixer::prefixPath` with the disk's prefix.
    fn prefixed(&self, path: &str) -> String {
        let path = path.trim_start_matches(['/', '\\']);

        if self.config.path_prefix.is_empty() {
            path.to_owned()
        } else {
            format!("{}/{path}", self.config.path_prefix)
        }
    }

    /// The absolute URL of a prefixed location: each segment `rawurlencode`d, resolved against the
    /// base URL as sabre's client resolves relative URLs.
    fn url(&self, location: &str) -> laravel::Result<String> {
        let encoded = location
            .split('/')
            .map(|part| utf8_percent_encode(part, RAW_URL_ENCODE).to_string())
            .collect::<Vec<_>>()
            .join("/");

        Ok(url::Url::parse(&self.config.base_uri)?.join(&encoded)?.to_string())
    }

    /// A request with the disk's credentials. Transfers can be long, so there's no timeout, as with
    /// sabre's client.
    fn request(&self, method: Method, url: String) -> PendingRequest {
        let request = client::request(method, url).timeout(0.seconds());

        if self.config.username.is_empty() && self.config.password.is_empty() {
            request
        } else {
            request.basic_auth(&self.config.username, &self.config.password)
        }
    }

    /// `PROPFIND` with depth 0 for one property: `None` for a 404, otherwise the response.
    async fn propfind(&self, location: &str, property: &str) -> laravel::Result<Option<Response>> {
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<d:propfind xmlns:d=\"DAV:\"><d:prop><d:{property}/></d:prop></d:propfind>"
        );
        let response = self
            .request(method("PROPFIND"), self.url(location)?)
            .header("Depth", "0")
            .body(body, "application/xml")
            .send()
            .await?;

        match response.status().as_u16() {
            404 => Ok(None),
            status if status >= 400 => Err(laravel::Error::msg(format!("PROPFIND {location} answered {status}."))),
            _ => Ok(Some(response)),
        }
    }

    /// `directoryExists`: whether the location is a collection.
    async fn directory_exists(&self, location: &str) -> laravel::Result<bool> {
        Ok(self
            .propfind(location, "resourcetype")
            .await?
            .and_then(|response| dav_property(&response.text(), "resourcetype"))
            .is_some_and(|resource_type| resource_type.contains("collection")))
    }

    /// `createParentDirFor`: creates each missing collection above `path`, one `MKCOL` at a time
    /// (405, already there, is fine).
    async fn create_parent_directory(&self, path: &str) -> laravel::Result<()> {
        let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
        let location = self.prefixed(parent);
        let location = location.trim_end_matches('/');

        if location.is_empty() || self.directory_exists(location).await? {
            return Ok(());
        }

        let mut directory = String::new();
        for part in location.split('/') {
            if part.is_empty() || part == "." {
                return Ok(());
            }
            if !directory.is_empty() {
                directory.push('/');
            }
            directory.push_str(part);

            if self.directory_exists(&directory).await? {
                continue;
            }

            let status = self
                .request(method("MKCOL"), self.url(&format!("{directory}/"))?)
                .send()
                .await?
                .status()
                .as_u16();

            if status != 201 && status != 405 {
                return Err(laravel::Error::msg(format!(
                    "Unable to create directory {directory}: {status}."
                )));
            }
        }

        Ok(())
    }
}

#[async_trait]
impl RemoteDisk for WebDavDisk {
    fn name(&self) -> &'static str {
        "webdav"
    }

    fn storage_type(&self) -> SongStorageType {
        SongStorageType::WebDav
    }

    /// Sends the whole file as one body with a fixed `Content-Length`: streamed PUTs trip HTTP/2
    /// errors on Cloudflare-fronted NextCloud (PHP's `WebDAVStorage::putFile`).
    async fn put(&self, path: &str, contents: Vec<u8>) -> laravel::Result<()> {
        self.create_parent_directory(path).await?;

        let status = self
            .request(Method::PUT, self.url(&self.prefixed(path))?)
            .body(contents, "application/octet-stream")
            .send()
            .await?
            .status();

        if !status.is_success() {
            return Err(laravel::Error::msg(format!(
                "Unable to write file at location: {path}. Unexpected status code received: {}",
                status.as_u16()
            )));
        }

        Ok(())
    }

    async fn read_to(&self, path: &str, local_path: &Path) -> laravel::Result<()> {
        let response = self
            .request(Method::GET, self.url(&self.prefixed(path))?)
            .stream()
            .await?;

        if response.status().as_u16() != 200 {
            return Err(laravel::Error::msg(format!(
                "Unable to read file from location: {path}. Unexpected response code for GET: {}",
                response.status().as_u16()
            )));
        }

        let mut file = tokio::fs::File::create(local_path).await?;
        let mut chunks = std::pin::pin!(response.chunks());
        while let Some(chunk) = chunks.try_next().await? {
            file.write_all(&chunk).await?;
        }
        file.flush().await?;

        Ok(())
    }

    /// A 404 counts as deleted.
    async fn delete(&self, path: &str) -> laravel::Result<()> {
        let status = self
            .request(Method::DELETE, self.url(&self.prefixed(path))?)
            .send()
            .await?
            .status();

        if status.as_u16() != 404 && !status.is_success() {
            return Err(laravel::Error::msg(format!(
                "Unable to delete file located at: {path}. Unexpected status code received while deleting file: {}",
                status.as_u16()
            )));
        }

        Ok(())
    }

    /// The server copies (`COPY` with an absolute `Destination`).
    async fn copy(&self, from: &str, to: &str) -> laravel::Result<()> {
        if from == to {
            return Ok(());
        }

        self.create_parent_directory(to).await?;

        let status = self
            .request(method("COPY"), self.url(&self.prefixed(from))?)
            .header("Destination", self.url(&self.prefixed(to))?)
            .send()
            .await?
            .status();

        if !status.is_success() {
            return Err(laravel::Error::msg(format!(
                "Unable to copy file from {from} to {to}: COPY command returned unexpected status code: {}",
                status.as_u16()
            )));
        }

        Ok(())
    }

    /// `getcontentlength` as PHP's `(int)` reads it. Any failure, the transport's included, is
    /// `None`, as Flysystem wraps them all in `UnableToRetrieveMetadata`.
    async fn size(&self, path: &str) -> laravel::Result<Option<u64>> {
        let Ok(Some(response)) = self.propfind(&self.prefixed(path), "getcontentlength").await else {
            return Ok(None);
        };

        Ok(dav_property(&response.text(), "getcontentlength").map(|length| php_int(&length)))
    }
}

fn method(name: &str) -> Method {
    Method::from_bytes(name.as_bytes()).expect("a valid method name")
}

/// The text (or, for an element without text, the child elements' names) of the `DAV:` property in
/// the first response's successful `propstat`, as sabre's `propFind` returns it with depth 0.
fn dav_property(multistatus: &str, name: &str) -> Option<String> {
    let document = roxmltree::Document::parse(multistatus).ok()?;
    let is_dav = |node: &roxmltree::Node, local: &str| {
        node.tag_name().namespace() == Some("DAV:") && node.tag_name().name() == local
    };

    let response = document.descendants().find(|node| is_dav(node, "response"))?;
    let propstat = response.children().find(|node| {
        is_dav(node, "propstat")
            && node
                .children()
                .find(|child| is_dav(child, "status"))
                .and_then(|status| status.text())
                .is_some_and(|status| status.split_whitespace().nth(1) == Some("200"))
    })?;
    let property = propstat.descendants().find(|node| is_dav(node, name))?;

    let children = property
        .children()
        .filter(roxmltree::Node::is_element)
        .map(|child| child.tag_name().name().to_owned())
        .collect::<Vec<_>>();

    Some(if children.is_empty() {
        property.text().unwrap_or_default().to_owned()
    } else {
        children.join(" ")
    })
}

/// PHP's `(int)` of a numeric string: its leading digits after whitespace, else 0.
fn php_int(text: &str) -> u64 {
    let digits: String = text.trim_start().chars().take_while(char::is_ascii_digit).collect();

    digits.parse().unwrap_or(0)
}
