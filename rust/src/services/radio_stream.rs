//! Port of `App\Services\Radio` — `RadioStreamService`, `RadioStreamConnector`,
//! `RadioStreamProxy` and `RadioStreamMetadata` — the ICY proxy behind
//! `GET radio/stream/{radioStation}`.
//!
//! PHP answers the stream route with a `StreamedResponse` whose callback opens the station's URL
//! over a pinned connection ([`connect`]), then reads it 8 KiB at a time, echoing the audio and
//! stripping each ICY metadata block. Rust builds the response body as a stream over the same
//! pinned connection, so the client gets the same bytes, and the upstream stops as soon as the
//! client disconnects: dropping the body drops the connection.

use std::time::Duration;

use axum::body::Body;
use futures_util::{Stream, StreamExt, stream};
use laravel::cache;
use laravel::http::client::StreamedResponse;
use laravel::http::{Method, Response, header};
use laravel::time::ToSpan;
use serde::{Deserialize, Serialize};

use crate::helpers::php;
use crate::models::RadioStation;
use crate::services::network::Network;
use crate::services::safe_http::SafeHttp;

/// PHP's `fopen` context `'timeout' => 5`: every read, and the connection itself, waits at most
/// this long.
const TIMEOUT: Duration = Duration::from_secs(5);

/// `RadioStreamProxy::proxyRawStream` and `proxyWithMetadata` read this many bytes at a time.
const CHUNK_SIZE: usize = 8192;

/// `RadioStreamMetadata::cache` keeps a title this long.
const METADATA_TTL_SECONDS: i64 = 10 * 60;

/// `RadioStreamService::stream`: the station's audio with the ICY metadata stripped, sent with
/// PHP's three headers.
pub async fn stream(station: &RadioStation) -> laravel::Result<Response> {
    let response = match connect(&station.url).await? {
        Some(response) => response,
        // Nothing to stream, so an empty streamed body: one poll that yields nothing, so hyper
        // sends no Content-Length, as PHP's streamed response has none.
        None => {
            return streamed_response(Body::from_stream(stream::once(async {
                tokio::task::yield_now().await;
                Ok::<_, std::io::Error>(Vec::new())
            })));
        }
    };

    // `RadioStreamProxy::extractIcyMetaInt`: the first `icy-metaint` header's value, as PHP's
    // `(int)` cast reads it. Without one (or with 0) the stream carries no metadata to strip.
    let meta_int = response
        .headers()
        .get_all("icy-metaint")
        .iter()
        .find_map(|value| value.to_str().ok().map(php_int));

    let body = match meta_int {
        // 0 (or no header) means no metadata to strip; a negative value would make PHP's `fread`
        // throw, and nothing serves one.
        None | Some(..=0) => raw_body(response),
        Some(meta_int) => metadata_body(response, station, meta_int as usize),
    };

    streamed_response(body)
}

/// The upstream's next piece, `None` once the stream has ended, an error included.
async fn next_chunk<S: Stream<Item = Option<Vec<u8>>> + Send + Unpin>(chunks: &mut S) -> Option<Vec<u8>> {
    match StreamExt::next(chunks).await {
        Some(Some(chunk)) => Some(chunk),
        _ => None,
    }
}

/// `RadioStreamConnector::connect`: open the station's URL as a stream, asking for ICY metadata,
/// or `None` when the URL isn't safe to reach, the attempt fails, or the retry without the
/// metadata request fails too.
///
/// The connection is pinned the way `SafeHttp` pins its requests — to the public addresses
/// [`Network`] validated, with the original `Host` header and TLS peer name, no redirects, and
/// nothing else ever resolved — so it lands on the answer that was checked, the way PHP dials
/// the address `fopen` would otherwise resolve again.
pub async fn connect(url: &str) -> laravel::Result<Option<StreamedResponse>> {
    let network = laravel::resolve::<Network>().await?;
    let safe = SafeHttp::new(network.into()).timeout(TIMEOUT).connect_timeout(TIMEOUT);

    Ok(match attempt(&safe, url, true).await {
        Some(response) => Some(response),
        None => attempt(&safe, url, false).await,
    })
}

/// One attempt to open `url` as a stream: `None` when the connection can't be made or the status
/// is 4xx or 5xx, as `fopen` fails on both.
async fn attempt(safe: &SafeHttp, url: &str, icy: bool) -> Option<StreamedResponse> {
    let mut request = safe.pinned(Method::GET, url).await.ok()?;
    if icy {
        request = request.header("Icy-MetaData", "1");
    }

    request
        .stream()
        .await
        .ok()
        .filter(|response| response.status().as_u16() < 400)
}

/// The upstream's bytes as they come, `RadioStreamProxy::proxyRawStream`.
fn raw_body(response: StreamedResponse) -> Body {
    body_from(response.chunks().map(|item| item.ok().map(|bytes| bytes.to_vec())))
}

/// `RadioStreamProxy::proxyWithMetadata`: the audio with each metadata block stripped, and every
/// `StreamTitle` it finds cached under the station.
fn metadata_body(response: StreamedResponse, station: &RadioStation, meta_int: usize) -> Body {
    let pump = Pump {
        chunks: response.chunks().map(|item| item.ok().map(|bytes| bytes.to_vec())),
        buffered: Vec::new(),
        bytes_until_meta: meta_int,
        meta_int,
        station: station.clone(),
    };

    Body::from_stream(stream::try_unfold(pump, |mut pump| async move {
        let Some(chunk) = pump.next().await else {
            return Ok(None);
        };
        Ok::<_, std::io::Error>(Some((chunk, pump)))
    }))
}

fn body_from<S>(chunks: S) -> Body
where
    S: Stream<Item = Option<Vec<u8>>> + Send + Unpin + 'static,
{
    Body::from_stream(stream::try_unfold(chunks, |mut chunks| async move {
        let Some(chunk) = next_chunk(&mut chunks).await else {
            return Ok(None);
        };
        Ok::<_, std::io::Error>(Some((chunk, chunks)))
    }))
}

/// The three headers PHP's `StreamedResponse` carries.
fn streamed_response(body: Body) -> laravel::Result<Response> {
    let response = axum::http::Response::builder()
        .header(header::CONTENT_TYPE, "audio/mpeg")
        .header(header::CACHE_CONTROL, "no-cache, no-store")
        .header(header::CONNECTION, "close")
        .body(body)?;

    Ok(Response::from_http(response))
}

/// `RadioStreamMetadata`: the last title a station's stream announced and when it did.
///
/// The entry is Rust's own (`koel_rust_` prefix): PHP keeps its `radio.metadata.{id}` in the
/// serialized form its cache store reads, so a row PHP wrote would fail Rust's read if the two
/// shared a store, and the other way around.
pub mod metadata {
    use super::*;

    #[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Cached {
        pub stream_title: Option<String>,
        pub updated_at: Option<String>,
    }

    /// `RadioStreamMetadata::cache`.
    pub async fn cache(station: &RadioStation, stream_title: &str) -> laravel::Result<()> {
        // `now()->toISOString()`: UTC, six fractional digits, a `Z`.
        let updated_at = laravel::now()
            .timestamp()
            .strftime("%Y-%m-%dT%H:%M:%S.%6fZ")
            .to_string();

        cache::put(
            &cache_key(station),
            &Cached {
                stream_title: Some(stream_title.to_owned()),
                updated_at: Some(updated_at),
            },
            METADATA_TTL_SECONDS.seconds(),
        )
        .await
    }

    /// `RadioStreamMetadata::getCached`, with its default when nothing is cached.
    pub async fn get_cached(station: &RadioStation) -> laravel::Result<Cached> {
        Ok(cache::get::<Cached>(&cache_key(station)).await?.unwrap_or_default())
    }

    pub fn cache_key(station: &RadioStation) -> String {
        format!("koel_rust_radio.metadata.{}", station.id.as_str())
    }

    /// `RadioStreamMetadata::parseIcyBlock`: `/StreamTitle='(.*?)';/` on the block's bytes, the
    /// capture `trim()`ed, and `None` when the match is missing or the title is empty.
    pub fn parse_icy_block(block: &[u8]) -> Option<String> {
        const NEEDLE: &[u8] = b"StreamTitle='";

        let mut rest = block;
        while let Some(start) = find(rest, NEEDLE) {
            let after = &rest[start + NEEDLE.len()..];
            // `(.*?)';` is the shortest capture that `';` ends, and `.` never matches a newline,
            // so the capture runs to the first `';` before any newline; when a newline comes
            // first, this occurrence can't match and the next one is tried.
            match find(after, b"';") {
                Some(end) if !after[..end].contains(&b'\n') => {
                    let title = php::trim_bytes(&after[..end]);
                    return (!title.is_empty()).then(|| String::from_utf8_lossy(title).into_owned());
                }
                _ => rest = &rest[start + 1..],
            }
        }

        None
    }

    fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack.windows(needle.len()).position(|window| window == needle)
    }
}

/// The metadata pump's state: the upstream's pieces (one buffered, not yet consumed), how many
/// audio bytes remain before the next metadata block, and the station whose titles are cached.
struct Pump<S> {
    chunks: S,
    buffered: Vec<u8>,
    bytes_until_meta: usize,
    meta_int: usize,
    station: RadioStation,
}

impl<S: Stream<Item = Option<Vec<u8>>> + Send + Unpin> Pump<S> {
    /// `proxyWithMetadata`, one piece of audio at a time: `None` once the stream has ended.
    async fn next(&mut self) -> Option<Vec<u8>> {
        let chunk_size = self.bytes_until_meta.min(CHUNK_SIZE);
        let data = self.read_up_to(chunk_size).await?;
        self.bytes_until_meta -= data.len();

        if self.bytes_until_meta == 0 {
            self.process_metadata_block().await;
            self.bytes_until_meta = self.meta_int;
        }

        Some(data)
    }

    /// `processMetadataBlock`: the length byte, the block it names, and the title in it. A block
    /// the stream ends short of is parsed as it is, as `readExactly`'s return value is.
    async fn process_metadata_block(&mut self) {
        let Some(length_byte) = self.read_exactly(1).await else {
            return;
        };
        let metadata_length = usize::from(length_byte[0]) * 16;
        if metadata_length == 0 {
            return;
        }
        let Some(block) = self.read_exactly(metadata_length).await else {
            return;
        };

        if let Some(title) = metadata::parse_icy_block(&block)
            && let Err(error) = metadata::cache(&self.station, &title).await
        {
            tracing::error!(error = %error, "Failed to cache the radio station's now playing title");
        }
    }

    /// Up to `n` bytes of the stream, from the buffer first: `None` once it has ended.
    async fn read_up_to(&mut self, n: usize) -> Option<Vec<u8>> {
        while self.buffered.is_empty() {
            match next_chunk(&mut self.chunks).await {
                Some(chunk) if !chunk.is_empty() => self.buffered = chunk,
                Some(_) => continue,
                None => return None,
            }
        }

        let taken = self.buffered.len().min(n);
        Some(self.buffered.drain(..taken).collect())
    }

    /// `readExactly`: exactly `n` bytes, or what the stream had when it ended.
    async fn read_exactly(&mut self, n: usize) -> Option<Vec<u8>> {
        let mut data = Vec::with_capacity(n);
        while data.len() < n {
            let Some(chunk) = self.read_up_to(n - data.len()).await else {
                break;
            };
            data.extend(chunk);
        }

        (!data.is_empty()).then_some(data)
    }
}

/// Drives the metadata pump over fixed pieces, the way `RadioStreamProxyTest` replays its
/// `TrickleStream`: `tests/it/radio_stream.rs` feeds the pieces a slow network stream would
/// deliver and checks what comes out and what gets cached, with no network involved.
#[doc(hidden)]
pub mod testing {
    use super::*;

    pub async fn pump_pieces(
        station: &RadioStation,
        pieces: Vec<Option<Vec<u8>>>,
        meta_int: usize,
    ) -> laravel::Result<Vec<u8>> {
        let mut pump = Pump {
            chunks: stream::iter(pieces),
            buffered: Vec::new(),
            bytes_until_meta: meta_int,
            meta_int,
            station: station.clone(),
        };

        let mut output = Vec::new();
        while let Some(piece) = pump.next().await {
            output.extend(piece);
        }

        Ok(output)
    }
}

/// PHP's `(int)` cast of a string: optional leading whitespace, an optional sign, then the
/// leading digits, so `0` when there are none.
fn php_int(value: &str) -> i64 {
    let value = value.trim_start_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
    let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
    let digits = &digits[..digits.bytes().take_while(u8::is_ascii_digit).count()];

    let number = digits.parse::<i64>().unwrap_or(0);
    if value.starts_with('-') { -number } else { number }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn php_int_reads_leading_digits_like_php_casts() {
        assert_eq!(php_int("8192"), 8192);
        assert_eq!(php_int(" 8192 "), 8192);
        assert_eq!(php_int("12abc"), 12);
        assert_eq!(php_int("-5"), -5);
        assert_eq!(php_int("+5"), 5);
        assert_eq!(php_int(""), 0);
        assert_eq!(php_int("abc"), 0);
    }
}
