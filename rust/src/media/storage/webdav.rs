//! app/Services/SongStorages/WebDAVStorage on the `webdav` disk, which speaks WebDAV over HTTP the
//! way league/flysystem-webdav (sabre/dav's client) does for PHP.

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use async_trait::async_trait;
use futures_util::TryStreamExt as _;
use laravel::http::client::{self, PendingRequest, Response, StreamedResponse};
use laravel::http::{HeaderMap, Method};
use laravel::prelude::*;
use laravel::storage::Bytes;
use md5::Md5;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use sha2::{Digest as _, Sha256};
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
    /// The server's Digest challenge, once a 401 has brought one.
    digest: Mutex<Option<DigestChallenge>>,
}

impl WebDavDisk {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            digest: Mutex::new(None),
        }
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

    /// A request with the disk's credentials: Basic, or Digest once a server has asked for it.
    /// Transfers can be long, so there's no timeout, as with sabre's client.
    fn request(&self, method: &Method, url: &str) -> PendingRequest {
        let request = client::request(method.clone(), url).timeout(0.seconds());
        let Config { username, password, .. } = &self.config;

        if username.is_empty() && password.is_empty() {
            return request;
        }

        let digest = self
            .digest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
            .map(|digest| digest.authorization(method, url, username, password));

        match digest {
            Some(authorization) => request.header("Authorization", authorization),
            None => request.basic_auth(username, password),
        }
    }

    /// Sends the request `build` makes; when the server answers 401 with a Digest challenge (as
    /// sabre's client negotiates through curl), it learns the challenge and sends it once more.
    async fn send(
        &self,
        method: Method,
        url: String,
        build: impl Fn(PendingRequest) -> PendingRequest,
    ) -> laravel::Result<Response> {
        let response = build(self.request(&method, &url)).send().await?;

        if response.status().as_u16() == 401 && self.learn_digest(response.headers()) {
            return Ok(build(self.request(&method, &url)).send().await?);
        }

        Ok(response)
    }

    /// [`Self::send`] for a response read as a stream.
    async fn stream(&self, method: Method, url: String) -> laravel::Result<StreamedResponse> {
        let response = self.request(&method, &url).stream().await?;

        if response.status().as_u16() == 401 && self.learn_digest(response.headers()) {
            return Ok(self.request(&method, &url).stream().await?);
        }

        Ok(response)
    }

    /// Keeps the Digest challenge of a 401, for this and later requests. False when there's none
    /// (or no credentials to answer it with).
    fn learn_digest(&self, headers: &HeaderMap) -> bool {
        if self.config.username.is_empty() && self.config.password.is_empty() {
            return false;
        }

        let Some(challenge) = headers
            .get_all("www-authenticate")
            .iter()
            .find_map(|value| DigestChallenge::parse(&String::from_utf8_lossy(value.as_bytes())))
        else {
            return false;
        };

        *self.digest.lock().unwrap_or_else(PoisonError::into_inner) = Some(challenge);

        true
    }

    /// `PROPFIND` with depth 0 for one property: `None` for a 404, otherwise the response.
    async fn propfind(&self, location: &str, property: &str) -> laravel::Result<Option<Response>> {
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<d:propfind xmlns:d=\"DAV:\"><d:prop><d:{property}/></d:prop></d:propfind>"
        );
        let response = self
            .send(method("PROPFIND"), self.url(location)?, |request| {
                request.header("Depth", "0").body(body.clone(), "application/xml")
            })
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
                .send(method("MKCOL"), self.url(&format!("{directory}/"))?, |request| request)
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

        let contents = Bytes::from(contents);
        let status = self
            .send(Method::PUT, self.url(&self.prefixed(path))?, |request| {
                request.body(contents.clone(), "application/octet-stream")
            })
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
        let response = self.stream(Method::GET, self.url(&self.prefixed(path))?).await?;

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
            .send(Method::DELETE, self.url(&self.prefixed(path))?, |request| request)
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

        let destination = self.url(&self.prefixed(to))?;
        let status = self
            .send(method("COPY"), self.url(&self.prefixed(from))?, |request| {
                request.header("Destination", &destination)
            })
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

/// A server's `WWW-Authenticate: Digest` challenge (RFC 7616), answered the way curl answers it for
/// sabre's client: MD5 or SHA-256 (and their `-sess` forms), `qop=auth` when offered, and a nonce
/// count that grows with each request on the same nonce.
#[derive(Clone, Debug)]
struct DigestChallenge {
    realm: String,
    nonce: String,
    opaque: Option<String>,
    algorithm: String,
    /// Whether the server offered `qop=auth`; without it, the RFC 2069 form.
    qop_auth: bool,
    nonce_count: u32,
}

impl DigestChallenge {
    /// The Digest challenge in a `WWW-Authenticate` value, which may list other schemes first.
    fn parse(header: &str) -> Option<Self> {
        let at = header.to_ascii_lowercase().find("digest ")?;
        let params = digest_params(&header[at + "digest ".len()..]);
        let param = |name: &str| {
            params
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.clone())
        };

        Some(Self {
            realm: param("realm").unwrap_or_default(),
            nonce: param("nonce")?,
            opaque: param("opaque"),
            algorithm: param("algorithm").unwrap_or_else(|| "MD5".into()),
            qop_auth: param("qop")
                .is_some_and(|qop| qop.split(',').any(|option| option.trim().eq_ignore_ascii_case("auth"))),
            nonce_count: 0,
        })
    }

    /// The `Authorization` value for a request; `uri` is its path and query.
    fn authorization(&mut self, method: &Method, url: &str, username: &str, password: &str) -> String {
        let uri = url::Url::parse(url).map_or_else(
            |_| url.to_owned(),
            |url| {
                format!(
                    "{}{}",
                    url.path(),
                    url.query().map(|query| format!("?{query}")).unwrap_or_default()
                )
            },
        );
        let hash = |text: String| -> String {
            if self.algorithm.to_ascii_uppercase().starts_with("SHA-256") {
                hex(&Sha256::digest(text.as_bytes()))
            } else {
                hex(&Md5::digest(text.as_bytes()))
            }
        };

        self.nonce_count += 1;
        let nc = format!("{:08x}", self.nonce_count);
        let cnonce = hex(&Md5::digest(
            format!(
                "{}{nc}",
                <crate::helpers::Ulid as crate::helpers::TestableIdentifier>::generate()
            )
            .as_bytes(),
        ))[..16]
            .to_owned();

        let mut ha1 = hash(format!("{username}:{}:{password}", self.realm));
        if self.algorithm.to_ascii_lowercase().ends_with("-sess") {
            ha1 = hash(format!("{ha1}:{}:{cnonce}", self.nonce));
        }
        let ha2 = hash(format!("{}:{uri}", method.as_str()));

        let mut value = format!(
            "Digest username=\"{username}\", realm=\"{}\", nonce=\"{}\", uri=\"{uri}\"",
            self.realm, self.nonce
        );
        if self.qop_auth {
            let response = hash(format!("{ha1}:{}:{nc}:{cnonce}:auth:{ha2}", self.nonce));
            value.push_str(&format!(
                ", cnonce=\"{cnonce}\", nc={nc}, qop=auth, response=\"{response}\""
            ));
        } else {
            let response = hash(format!("{ha1}:{}:{ha2}", self.nonce));
            value.push_str(&format!(", response=\"{response}\""));
        }
        if let Some(opaque) = &self.opaque {
            value.push_str(&format!(", opaque=\"{opaque}\""));
        }
        value.push_str(&format!(", algorithm={}", self.algorithm));

        value
    }
}

/// `key=value` and `key="quoted, \"value\""` pairs separated by commas.
fn digest_params(text: &str) -> Vec<(String, String)> {
    let mut params = Vec::new();
    let mut chars = text.chars().peekable();

    loop {
        while chars.next_if(|c| c.is_whitespace() || *c == ',').is_some() {}
        let key: String = std::iter::from_fn(|| chars.next_if(|c| *c != '=' && *c != ',')).collect();
        if key.trim().is_empty() || chars.next() != Some('=') {
            break;
        }

        let mut value = String::new();
        if chars.next_if_eq(&'"').is_some() {
            while let Some(c) = chars.next() {
                match c {
                    '\\' => value.extend(chars.next()),
                    '"' => break,
                    _ => value.push(c),
                }
            }
        } else {
            value = std::iter::from_fn(|| chars.next_if(|c| *c != ','))
                .collect::<String>()
                .trim()
                .to_owned();
        }

        params.push((key.trim().to_owned(), value));
    }

    params
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
