//! app/Services/SongStorages/S3UploadUrlSigner: presigned PUT URLs that bind the upload's size and
//! forbid overwriting, and the presigned GET URLs PHP's `temporaryUrl` makes.
//!
//! The AWS SDK leaves `Content-Length` and `If-None-Match` out of a presigned URL's signature;
//! PHP signs them anyway with a subclass of `S3SignatureV4`, so a client can't upload more than it
//! declared or replace an existing object. Laravel Rust's `temporary_upload_url` signs neither, so
//! this signs the request itself with Signature Version 4, producing the URL PHP produces (same
//! query parameters in the same order) for the same time.
//!
//! The access keys come from the `s3` disk (`AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` and
//! `AWS_SESSION_TOKEN`) or, without them, from the AWS SDK's default credential chain, as PHP's
//! SDK finds them: environment variables, the shared config and credentials files and profile, web
//! identity tokens, the ECS container endpoint and the EC2 instance role. A session token is signed
//! into the URL as `X-Amz-Security-Token`.

use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use aws_config::default_provider::credentials::DefaultCredentialsChain;
use aws_config::imds;
use aws_config::provider_config::ProviderConfig;
use aws_credential_types::Credentials;
use aws_credential_types::provider::{ProvideCredentials, SharedCredentialsProvider};
use aws_smithy_http_client::tls::{Provider, rustls_provider::CryptoMode};
use hmac::{Hmac, KeyInit, Mac};
use laravel::config::filesystems::{DiskConfig, S3Disk};
use laravel::time::Timestamp;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use sha2::{Digest, Sha256};

use super::{PresignedUpload, hex};

/// What `rawurlencode` leaves alone: letters, digits, and `-_.~`.
const UNRESERVED: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');

/// The longest a SigV4 presigned URL may last.
const MAX_EXPIRES_SECONDS: i64 = 7 * 24 * 60 * 60;

/// How long before they expire cached credentials from the default chain are fetched again.
const CREDENTIALS_REFRESH_MARGIN: Duration = Duration::from_secs(5 * 60);

/// The default chain's credentials, shared by every signer in the process, until they near expiry.
static CHAIN_CREDENTIALS: LazyLock<Mutex<Option<Credentials>>> = LazyLock::new(Mutex::default);

/// Signs direct uploads to the `s3` disk's bucket.
#[derive(Clone, Debug)]
pub struct S3UploadUrlSigner {
    disk: S3Disk,
    /// Where the credentials come from when the disk has none: the default chain unless set.
    credentials: Option<SharedCredentialsProvider>,
}

impl S3UploadUrlSigner {
    /// The signer for the `s3` disk.
    ///
    /// # Errors
    ///
    /// Fails when the `s3` disk isn't an S3 bucket.
    pub fn new() -> laravel::Result<Self> {
        match laravel::config().filesystems.disks.get("s3") {
            Some(DiskConfig::S3(disk)) => Ok(Self::for_disk(disk.clone())),
            _ => Err(laravel::Error::msg("The s3 disk is not an S3 bucket.")),
        }
    }

    pub fn for_disk(disk: S3Disk) -> Self {
        Self {
            disk,
            credentials: None,
        }
    }

    /// Takes credentials from `provider` when the disk has none, instead of the default chain.
    #[must_use]
    pub fn with_credentials_provider(mut self, provider: impl ProvideCredentials + 'static) -> Self {
        self.credentials = Some(SharedCredentialsProvider::new(provider));
        self
    }

    /// The AWS SDK's default credential chain for `region`. `imds_endpoint` replaces the EC2
    /// instance metadata endpoint (`http://169.254.169.254`), for tests.
    pub async fn default_chain(region: &str, imds_endpoint: Option<&str>) -> laravel::Result<DefaultCredentialsChain> {
        let http_client = aws_smithy_http_client::Builder::new()
            .tls_provider(Provider::Rustls(CryptoMode::Ring))
            .build_https();
        let config = ProviderConfig::without_region().with_http_client(http_client);
        let mut chain = DefaultCredentialsChain::builder()
            .region(aws_config::Region::new(region.to_owned()))
            .configure(config.clone());
        if let Some(endpoint) = imds_endpoint {
            chain = chain.imds_client(
                imds::Client::builder()
                    .configure(&config)
                    .endpoint(endpoint)
                    .map_err(|error| laravel::Error::msg(error.to_string()))?
                    .build(),
            );
        }

        Ok(chain.build().await)
    }

    /// The disk's keys, else the configured provider's, else the default chain's (cached until
    /// five minutes before they expire).
    async fn credentials(&self) -> laravel::Result<Credentials> {
        if let Some(keys) = &self.disk.credentials {
            return Ok(Credentials::new(
                &keys.access_key,
                &keys.secret_key,
                keys.session_token.clone(),
                None,
                "s3-disk",
            ));
        }

        if let Some(provider) = &self.credentials {
            return provide(provider).await;
        }

        let cached = CHAIN_CREDENTIALS.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(credentials) = cached.filter(|credentials| {
            credentials
                .expiry()
                .is_none_or(|expiry| expiry > SystemTime::now() + CREDENTIALS_REFRESH_MARGIN)
        }) {
            return Ok(credentials);
        }

        let credentials = provide(&Self::default_chain(&self.disk.region, None).await?).await?;
        *CHAIN_CREDENTIALS.lock().unwrap_or_else(PoisonError::into_inner) = Some(credentials.clone());

        Ok(credentials)
    }

    /// `sign`: a URL that uploads exactly `size` bytes to `key` with a PUT, and only when no object
    /// is there yet, until `expires_at`.
    ///
    /// # Errors
    ///
    /// Fails when no credentials can be found or the disk's endpoint isn't a URL.
    pub async fn sign(&self, key: &str, size: u64, expires_at: Timestamp) -> laravel::Result<PresignedUpload> {
        self.sign_at(key, size, expires_at, laravel::now().timestamp()).await
    }

    /// [`sign`](Self::sign) as of `now`.
    ///
    /// # Errors
    ///
    /// As [`sign`](Self::sign).
    pub async fn sign_at(
        &self,
        key: &str,
        size: u64,
        expires_at: Timestamp,
        now: Timestamp,
    ) -> laravel::Result<PresignedUpload> {
        let size = size.to_string();
        let url = self
            .presign(
                "PUT",
                key,
                &[("content-length", &size), ("if-none-match", "*")],
                expires_at,
                now,
            )
            .await?;

        Ok(PresignedUpload {
            key: key.to_owned(),
            url,
            headers: vec![("If-None-Match".to_owned(), "*".to_owned())],
            expires_at,
        })
    }

    /// A URL that downloads `key` with a GET until `expires_at`, signed as of `now`: the disk's
    /// `temporaryUrl`, as PHP's AWS SDK presigns it (Laravel Rust's `temporary_url` writes the
    /// Rust SDK's form, with other parameters).
    ///
    /// # Errors
    ///
    /// As [`sign`](Self::sign).
    pub async fn sign_download_at(&self, key: &str, expires_at: Timestamp, now: Timestamp) -> laravel::Result<String> {
        self.presign("GET", key, &[], expires_at, now).await
    }

    /// A Signature Version 4 query-string presigned URL for `method` on `key`, signing `host` and
    /// `headers` (lowercase names, in sorted order, all after `host` but `content-length`), with
    /// the query parameters in the order PHP's signer writes them.
    async fn presign(
        &self,
        method: &str,
        key: &str,
        headers: &[(&str, &str)],
        expires_at: Timestamp,
        now: Timestamp,
    ) -> laravel::Result<String> {
        let credentials = self.credentials().await?;
        let (origin, host, path) = self.location(key)?;

        let date = now.strftime("%Y%m%d").to_string();
        let time = now.strftime("%Y%m%dT%H%M%SZ").to_string();
        let scope = format!("{date}/{}/s3/aws4_request", self.disk.region);
        let expires = expires_at.duration_since(now).as_secs().clamp(0, MAX_EXPIRES_SECONDS);

        let mut signed: Vec<(&str, &str)> = headers.to_vec();
        signed.push(("host", &host));
        signed.sort_unstable();
        let signed_headers = signed.iter().map(|(name, _)| *name).collect::<Vec<_>>().join(";");
        let canonical_headers: String = signed.iter().map(|(name, value)| format!("{name}:{value}\n")).collect();

        let mut query = vec![("X-Amz-Content-Sha256", "UNSIGNED-PAYLOAD".to_owned())];
        if let Some(token) = credentials.session_token() {
            query.push(("X-Amz-Security-Token", token.to_owned()));
        }
        query.extend([
            ("X-Amz-Algorithm", "AWS4-HMAC-SHA256".to_owned()),
            ("X-Amz-Credential", format!("{}/{scope}", credentials.access_key_id())),
            ("X-Amz-Date", time.clone()),
            ("X-Amz-SignedHeaders", signed_headers.clone()),
            ("X-Amz-Expires", expires.to_string()),
        ]);

        let mut canonical_query: Vec<String> = query
            .iter()
            .map(|(name, value)| format!("{}={}", encode(name), encode(value)))
            .collect();
        canonical_query.sort();

        let canonical_request = format!(
            "{method}\n{path}\n{}\n{canonical_headers}\n{signed_headers}\nUNSIGNED-PAYLOAD",
            canonical_query.join("&"),
        );
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{time}\n{scope}\n{}",
            hex(&Sha256::digest(canonical_request.as_bytes()))
        );

        let signing_key = [date.as_str(), &self.disk.region, "s3", "aws4_request"].iter().fold(
            format!("AWS4{}", credentials.secret_access_key()).into_bytes(),
            |key, part| hmac(&key, part),
        );
        let signature = hex(&hmac(&signing_key, &string_to_sign));

        let query: Vec<String> = query
            .iter()
            .map(|(name, value)| format!("{}={}", encode(name), encode(value)))
            .chain(std::iter::once(format!("X-Amz-Signature={signature}")))
            .collect();

        Ok(format!("{origin}{path}?{}", query.join("&")))
    }

    /// The object's origin, host (with a port other than the scheme's), and encoded path: under the
    /// bucket's path on a path-style endpoint, otherwise on the bucket's own host.
    fn location(&self, key: &str) -> laravel::Result<(String, String, String)> {
        let bucket = &self.disk.bucket;
        let endpoint = match &self.disk.endpoint {
            Some(endpoint) => url::Url::parse(endpoint)?,
            None if self.disk.region == "us-east-1" => url::Url::parse("https://s3.amazonaws.com")?,
            None => url::Url::parse(&format!("https://s3.{}.amazonaws.com", self.disk.region))?,
        };
        let scheme = endpoint.scheme();
        let mut host = endpoint
            .host_str()
            .ok_or_else(|| laravel::Error::msg("The S3 endpoint has no host."))?
            .to_owned();
        if let Some(port) = endpoint.port() {
            host = format!("{host}:{port}");
        }

        let key: Vec<String> = key.split('/').map(encode).collect();
        let key = key.join("/");

        Ok(if self.disk.path_style {
            (format!("{scheme}://{host}"), host, format!("/{}/{key}", encode(bucket)))
        } else {
            let host = format!("{bucket}.{host}");
            (format!("{scheme}://{host}"), host, format!("/{key}"))
        })
    }
}

async fn provide(provider: &(impl ProvideCredentials + ?Sized)) -> laravel::Result<Credentials> {
    provider
        .provide_credentials()
        .await
        .map_err(|error| laravel::Error::msg(format!("No AWS credentials for presigned uploads: {error}")))
}

fn encode(value: &str) -> String {
    utf8_percent_encode(value, UNRESERVED).to_string()
}

fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes keys of any length");
    mac.update(data.as_bytes());

    mac.finalize().into_bytes().to_vec()
}
