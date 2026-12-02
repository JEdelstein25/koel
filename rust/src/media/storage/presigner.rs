//! app/Services/SongStorages/S3UploadUrlSigner: presigned PUT URLs that bind the upload's size and
//! forbid overwriting.
//!
//! The AWS SDK leaves `Content-Length` and `If-None-Match` out of a presigned URL's signature;
//! PHP signs them anyway with a subclass of `S3SignatureV4`, so a client can't upload more than it
//! declared or replace an existing object. Laravel Rust's `temporary_upload_url` signs neither, so
//! this signs the request itself with Signature Version 4, producing the URL PHP produces (same
//! query parameters in the same order) for the same time.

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

/// Signs direct uploads to the `s3` disk's bucket.
#[derive(Clone, Debug)]
pub struct S3UploadUrlSigner {
    disk: S3Disk,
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
        Self { disk }
    }

    /// `sign`: a URL that uploads exactly `size` bytes to `key` with a PUT, and only when no object
    /// is there yet, until `expires_at`.
    ///
    /// # Errors
    ///
    /// Fails when the disk has no access keys (the signature needs them) or its endpoint isn't a
    /// URL.
    pub fn sign(&self, key: &str, size: u64, expires_at: Timestamp) -> laravel::Result<PresignedUpload> {
        self.sign_at(key, size, expires_at, laravel::now().timestamp())
    }

    /// [`sign`](Self::sign) as of `now`.
    ///
    /// # Errors
    ///
    /// As [`sign`](Self::sign).
    pub fn sign_at(
        &self,
        key: &str,
        size: u64,
        expires_at: Timestamp,
        now: Timestamp,
    ) -> laravel::Result<PresignedUpload> {
        let credentials = self.disk.credentials.as_ref().ok_or_else(|| {
            laravel::Error::msg("Presigned uploads need AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY.")
        })?;
        let (origin, host, path) = self.location(key)?;

        let date = now.strftime("%Y%m%d").to_string();
        let time = now.strftime("%Y%m%dT%H%M%SZ").to_string();
        let scope = format!("{date}/{}/s3/aws4_request", self.disk.region);
        let expires = expires_at.duration_since(now).as_secs().clamp(0, MAX_EXPIRES_SECONDS);
        let signed_headers = "content-length;host;if-none-match";

        // In the order PHP's signer writes them.
        let mut query = vec![
            ("X-Amz-Content-Sha256", "UNSIGNED-PAYLOAD".to_owned()),
            ("X-Amz-Algorithm", "AWS4-HMAC-SHA256".to_owned()),
            ("X-Amz-Credential", format!("{}/{scope}", credentials.access_key)),
            ("X-Amz-Date", time.clone()),
            ("X-Amz-SignedHeaders", signed_headers.to_owned()),
            ("X-Amz-Expires", expires.to_string()),
        ];
        if let Some(token) = &credentials.session_token {
            query.push(("X-Amz-Security-Token", token.clone()));
        }

        let mut canonical_query: Vec<String> = query
            .iter()
            .map(|(name, value)| format!("{}={}", encode(name), encode(value)))
            .collect();
        canonical_query.sort();

        let canonical_request = format!(
            "PUT\n{path}\n{}\ncontent-length:{size}\nhost:{host}\nif-none-match:*\n\n{signed_headers}\nUNSIGNED-PAYLOAD",
            canonical_query.join("&"),
        );
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{time}\n{scope}\n{}",
            hex(&Sha256::digest(canonical_request.as_bytes()))
        );

        let signing_key = [date.as_str(), &self.disk.region, "s3", "aws4_request"]
            .iter()
            .fold(format!("AWS4{}", credentials.secret_key).into_bytes(), |key, part| {
                hmac(&key, part)
            });
        let signature = hex(&hmac(&signing_key, &string_to_sign));

        let query: Vec<String> = query
            .iter()
            .map(|(name, value)| format!("{}={}", encode(name), encode(value)))
            .chain(std::iter::once(format!("X-Amz-Signature={signature}")))
            .collect();

        Ok(PresignedUpload {
            key: key.to_owned(),
            url: format!("{origin}{path}?{}", query.join("&")),
            headers: vec![("If-None-Match".to_owned(), "*".to_owned())],
            expires_at,
        })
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

fn encode(value: &str) -> String {
    utf8_percent_encode(value, UNRESERVED).to_string()
}

fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes keys of any length");
    mac.update(data.as_bytes());

    mac.finalize().into_bytes().to_vec()
}
