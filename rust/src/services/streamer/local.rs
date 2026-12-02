//! The local streaming methods (`STREAMING_METHOD`): `PhpStreamerAdapter` with koel's
//! `StreamedFileResponse` (Symfony's `BinaryFileResponse`), `XSendFileStreamerAdapter` and
//! `XAccelRedirectStreamerAdapter`, header for header.

use std::io::SeekFrom;
use std::path::{Path, PathBuf};

use axum::body::Body;
use futures_util::stream;
use laravel::http::{HeaderValue, Request, Response, StatusCode, header};
use laravel::time::Timestamp;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use crate::http::errors;
use crate::http::proxy::Proxied;
use crate::models::Setting;

/// How much of the file each chunk of the body carries. Symfony's `BinaryFileResponse` writes 16 KiB at a time;
/// the client receives the same bytes either way, and each read here is a trip to tokio's blocking pool, so larger
/// reads stream a whole song several times faster (verify/bench-reports).
const CHUNK_SIZE: u64 = 256 * 1024;

/// `StreamsLocalPath::streamLocalPath`: the file at `path`, or `abort(404)` when it can't be read
/// (koel's 404 page for a browser).
///
/// As `BinaryFileResponse::prepare` does: `Content-Type` from libmagic (finfo), `inline` with the
/// file name, `Cache-Control: public`, the file's `Last-Modified`, and `Accept-Ranges: bytes` on
/// `GET` and `HEAD`. A `GET` with one `bytes=` range (and an `If-Range` that matches, if any) gets
/// `206` with that part; a bounded range past the end gets `416` with `Content-Length: 0` (koel's
/// `StreamedFileResponse`). Any other range, such as an open-ended one past the end, a reversed one,
/// several ranges or another unit, gets the whole file with `200`, as in PHP.
pub async fn stream_local_path(path: &str, request: &Request) -> laravel::Result<Response> {
    let Some(file) = open_readable(path).await else {
        return if errors::expects_json(request) {
            Err(laravel::abort(404))
        } else {
            Ok(errors::not_found_page(""))
        };
    };

    send_file(
        file,
        request,
        Sending {
            disposition: Some(disposition("inline", basename(path), None)?),
            empty_unsatisfiable: true,
            delete_after_send: None,
        },
    )
    .await
}

/// Laravel's `response()->download($path, $name)->deleteFileAfterSend($deleteAfterSend)`: Symfony's
/// `BinaryFileResponse` as [`stream_local_path`] sends it, but as an `attachment` named `name` (with
/// Laravel's transliterated fallback) or after the file, and with Symfony's own `416`, which keeps
/// the file's length in `Content-Length` though it sends no body. A file that can't be read is the
/// constructor's `FileException`, a `500`. With `delete_after_send`, the file is deleted once the
/// response is sent or the client goes away, whatever was sent.
pub async fn download_local_path(
    path: &str,
    name: Option<&str>,
    delete_after_send: bool,
    request: &Request,
) -> laravel::Result<Response> {
    let Some(file) = open_readable(path).await else {
        return Err(laravel::Error::msg("File must be readable."));
    };
    let disposition = match name {
        Some(name) => disposition("attachment", name, Some(download_fallback_name(name)))?,
        None => disposition("attachment", basename(path), None)?,
    };

    send_file(
        file,
        request,
        Sending {
            disposition: Some(disposition),
            empty_unsatisfiable: false,
            delete_after_send: delete_after_send.then(|| Path::new(path).to_owned()),
        },
    )
    .await
}

/// Laravel's `response()->file($path)`: Symfony's `BinaryFileResponse` as it comes, without a
/// `Content-Disposition`, and with Symfony's own `416`. A file that can't be read is the
/// constructor's `FileException`, a `500`.
pub async fn file_response(path: &str, request: &Request) -> laravel::Result<Response> {
    let Some(file) = open_readable(path).await else {
        return Err(laravel::Error::msg(format!("The file \"{path}\" does not exist")));
    };

    send_file(
        file,
        request,
        Sending {
            disposition: None,
            empty_unsatisfiable: false,
            delete_after_send: None,
        },
    )
    .await
}

/// How [`send_file`] differs between koel's `StreamedFileResponse`, Laravel's download and its
/// `response()->file()`.
struct Sending {
    disposition: Option<HeaderValue>,
    /// koel's `StreamedFileResponse` sends a `416` with `Content-Length: 0`.
    empty_unsatisfiable: bool,
    delete_after_send: Option<PathBuf>,
}

/// `BinaryFileResponse::prepare` and `sendContent` for an opened file.
async fn send_file(opened: Opened<'_>, request: &Request, sending: Sending) -> laravel::Result<Response> {
    let Opened {
        path,
        file,
        size,
        modified,
    } = opened;
    let content_type = mime_type(path, size).await?;
    let last_modified = Timestamp::from_second(modified)?
        .strftime("%a, %d %b %Y %H:%M:%S GMT")
        .to_string();

    let mut status = StatusCode::OK;
    let (mut offset, mut length) = (0, size);
    let mut content_range = None;

    let is_get = request.method() == laravel::http::Method::GET;
    if is_get
        && let Some(range) = request.header("range")
        && request
            .header("if-range")
            .is_none_or(|if_range| if_range == last_modified)
    {
        match byte_range(range, size) {
            ByteRange::Part(start, end) => {
                status = StatusCode::PARTIAL_CONTENT;
                (offset, length) = (start, end - start + 1);
                content_range = Some(format!("bytes {start}-{end}/{size}"));
            }
            ByteRange::Unsatisfiable => {
                status = StatusCode::RANGE_NOT_SATISFIABLE;
                if sending.empty_unsatisfiable {
                    length = 0;
                }
                content_range = Some(format!("bytes */{size}"));
            }
            ByteRange::Whole => {}
        }
    }

    let safe = is_get || request.method() == laravel::http::Method::HEAD;
    let mut builder = axum::http::Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CACHE_CONTROL, "public")
        .header(header::LAST_MODIFIED, last_modified)
        .header(header::CONTENT_LENGTH, length)
        .header(header::ACCEPT_RANGES, if safe { "bytes" } else { "none" });
    if let Some(disposition) = sending.disposition {
        builder = builder.header(header::CONTENT_DISPOSITION, disposition);
    }
    if let Some(content_range) = content_range {
        builder = builder.header(header::CONTENT_RANGE, content_range);
    }

    let deletion = sending.delete_after_send.map(DeleteOnDrop);
    let body = if status == StatusCode::RANGE_NOT_SATISFIABLE && length > 0 {
        // Symfony's 416 promises the file's length and sends nothing, so the client sees the connection
        // close after the headers, as from PHP. A body of unknown length keeps hyper from correcting
        // the header, and waiting once before it ends lets hyper send the headers first.
        Body::from_stream(stream::once(async {
            tokio::task::yield_now().await;
            Ok::<_, std::io::Error>(Vec::new())
        }))
    } else if status == StatusCode::RANGE_NOT_SATISFIABLE || request.method() == laravel::http::Method::HEAD {
        // Nothing to send, so nothing to wait for: `deletion` goes now. Any other method, such as
        // Subsonic's POST, gets the whole file, as from Symfony.
        Body::empty()
    } else {
        file_body(file, offset, length, deletion).await?
    };

    Ok(Response::from_http(builder.body(body)?))
}

/// Deletes a file sent with `deleteFileAfterSend` once the body that holds it is dropped: sent, or
/// abandoned by the client, as PHP's `finally` deletes it either way.
struct DeleteOnDrop(PathBuf);

impl Drop for DeleteOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// `ResponseFactory::fallbackName`: `Str::ascii` without `%`, or a `_` per character when nothing
/// is left. Laravel Rust's `Str::ascii` transliterates as PHP's portable-ascii does for the common
/// scripts; a character neither knows is dropped, as portable-ascii drops it.
fn download_fallback_name(name: &str) -> String {
    let fallback: String = deunicode::deunicode_with_tofu(name, "")
        .chars()
        .map(|c| if matches!(c, '\t' | '\n' | '\r') { ' ' } else { c })
        .filter(|&c| (' '..='~').contains(&c) && c != '%')
        .collect();

    if fallback.is_empty() {
        "_".repeat(name.chars().count())
    } else {
        fallback
    }
}

/// `XSendFileStreamerAdapter`: only the headers for Apache's mod_xsendfile, which serves the file.
/// PHP sends them with `header()` and `exit()`s before any middleware, so the response carries
/// nothing else, not even `Cache-Control`.
pub fn x_sendfile(path: &str) -> laravel::Result<Response> {
    headers_only([
        ("x-sendfile", path.to_owned()),
        ("content-type", extension_content_type(path)),
        ("content-disposition", quoted_disposition(path)),
    ])
}

/// `XAccelRedirectStreamerAdapter`: only the headers for nginx's X-Accel-Redirect, which serves the
/// file from `X-Media-Root` (see nginx.conf.example). The path is the song's with every occurrence
/// of the media path removed, after `/media/`, as PHP's `str_replace` makes it.
pub async fn x_accel_redirect(path: &str) -> laravel::Result<Response> {
    let media_path = match Setting::get("media_path", None).await? {
        Some(serde_json::Value::String(media_path)) => media_path,
        _ => String::new(),
    };
    let relative = if media_path.is_empty() {
        path.to_owned()
    } else {
        path.replace(&media_path, "")
    };

    headers_only([
        ("x-media-root", media_path),
        ("x-accel-redirect", format!("/media/{relative}")),
        ("content-type", extension_content_type(path)),
        ("content-disposition", quoted_disposition(path)),
    ])
}

fn headers_only<const N: usize>(headers: [(&'static str, String); N]) -> laravel::Result<Response> {
    let mut builder = axum::http::Response::builder();
    for (name, value) in headers {
        builder = builder.header(name, HeaderValue::from_bytes(value.as_bytes())?);
    }
    let mut response = Response::from_http(builder.body(Body::empty())?);
    // koel's response middleware leaves it with these headers, as PHP's `exit()` skips its middleware.
    let headers = response.headers().clone();
    response.extensions_mut().insert(Proxied(headers));

    Ok(response)
}

/// `'audio/' . pathinfo($path, PATHINFO_EXTENSION)`.
fn extension_content_type(path: &str) -> String {
    let name = basename(path);
    let extension = name.rfind('.').map_or("", |dot| &name[dot + 1..]);

    format!("audio/{extension}")
}

/// `'inline; filename="' . basename($path) . '"'`, as it is.
fn quoted_disposition(path: &str) -> String {
    format!("inline; filename=\"{}\"", basename(path))
}

/// PHP's `basename()`: the last path component, trailing slashes aside.
fn basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');

    trimmed.rsplit('/').next().unwrap_or(trimmed)
}

/// An opened file with its path, size and modification time.
struct Opened<'a> {
    path: &'a str,
    file: tokio::fs::File,
    size: u64,
    modified: i64,
}

/// `File::isReadable` and the size and modification time `BinaryFileResponse` reads.
async fn open_readable(path: &str) -> Option<Opened<'_>> {
    let file = tokio::fs::File::open(path).await.ok()?;
    let metadata = file.metadata().await.ok()?;
    let modified = metadata
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();

    Some(Opened {
        path,
        file,
        size: metadata.len(),
        modified: i64::try_from(modified).ok()?,
    })
}

/// `File::mimeType`: finfo's `FILEINFO_MIME_TYPE`, from the file's content. PHP's bundled libmagic
/// calls an empty file `application/x-empty`, where the system's says `inode/x-empty`.
pub async fn mime_type(path: &str, size: u64) -> laravel::Result<String> {
    if size == 0 {
        return Ok("application/x-empty".to_owned());
    }

    let path = Path::new(path).to_owned();
    tokio::task::spawn_blocking(move || {
        thread_local! {
            static COOKIE: Result<magic::Cookie<magic::cookie::Load>, String> = magic::Cookie::open(magic::cookie::Flags::MIME_TYPE)
                .map_err(|error| error.to_string())
                .and_then(|cookie| cookie.load(&Default::default()).map_err(|error| error.to_string()));
        }

        COOKIE.with(|cookie| match cookie {
            Ok(cookie) => cookie.file(&path).map_err(|error| laravel::Error::msg(error.to_string())),
            Err(error) => Err(laravel::Error::msg(format!("libmagic: {error}"))),
        })
    })
    .await?
}

/// What `BinaryFileResponse` serves for a `Range` header.
#[derive(Debug, PartialEq, Eq)]
enum ByteRange {
    Whole,
    /// The first and last byte.
    Part(u64, u64),
    /// Its `416`.
    Unsatisfiable,
}

/// The single range `BinaryFileResponse` honors: `bytes=start-end`, `bytes=start-` or
/// `bytes=-suffix`. Anything else gets the whole file.
fn byte_range(range: &str, size: u64) -> ByteRange {
    satisfiable(range, size).unwrap_or(ByteRange::Whole)
}

fn satisfiable(range: &str, size: u64) -> Option<ByteRange> {
    // `/^bytes=(\d*)-(\d*)$/i`
    let spec = range.get(..6).filter(|unit| unit.eq_ignore_ascii_case("bytes="))?;
    let (start, end) = range[spec.len()..].split_once('-')?;
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if !digits(start) || !digits(end) || (start.is_empty() && end.is_empty()) {
        return None;
    }
    // PHP's `(int)` saturates; `size` is far below either bound.
    let number = |part: &str| part.parse::<u64>().unwrap_or(u64::MAX);
    let last = size.checked_sub(1);

    let (start, end) = if start.is_empty() {
        // A suffix longer than the file selects the whole file.
        let suffix = number(end);
        (size.saturating_sub(suffix), last)
    } else {
        let end = if end.is_empty() { last } else { Some(number(end)) };
        (number(start), end)
    };

    // An empty file's last byte is -1 in PHP, which no start is at or below.
    let end = end?;
    if start > end {
        return None;
    }
    let Some(last) = last else {
        return Some(ByteRange::Unsatisfiable);
    };
    let end = end.min(last);

    Some(if start > end {
        ByteRange::Unsatisfiable
    } else {
        ByteRange::Part(start, end)
    })
}

/// `setContentDisposition($kind, $name, $fallback)` with `HeaderUtils::makeDisposition`. Without a
/// fallback, the name as it is when it's printable ASCII without `%`, else `_` for each other
/// character; `filename*=utf-8''<rawurlencoded name>` follows when the fallback differs; each is
/// quoted when it isn't a token.
fn disposition(kind: &str, name: &str, fallback: Option<String>) -> laravel::Result<HeaderValue> {
    let plain = |c: char| (' '..='~').contains(&c) && c != '%';
    let fallback = fallback.unwrap_or_else(|| name.chars().map(|c| if plain(c) { c } else { '_' }).collect());
    if name.contains(['/', '\\']) || fallback.contains(['/', '\\']) {
        return Err(laravel::Error::msg(
            "The filename and the fallback cannot contain the \"/\" and \"\\\" characters.",
        ));
    }

    let mut value = format!("{kind}; filename={}", quote(&fallback));
    if fallback != name {
        value.push_str("; filename*=");
        value.push_str(&quote(&format!("utf-8''{}", raw_url_encode(name))));
    }

    Ok(HeaderValue::from_str(&value)?)
}

/// `HeaderUtils::quote`.
fn quote(value: &str) -> String {
    let token = !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*.^_`|~-".contains(&byte));
    if token {
        value.to_owned()
    } else {
        format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

/// PHP's `rawurlencode`.
fn raw_url_encode(value: &str) -> String {
    use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
    const RAW: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');

    utf8_percent_encode(value, RAW).to_string()
}

/// `length` bytes of the file from `offset`, read in [`CHUNK_SIZE`] chunks as the client takes them.
async fn file_body(
    mut file: tokio::fs::File,
    offset: u64,
    length: u64,
    deletion: Option<DeleteOnDrop>,
) -> laravel::Result<Body> {
    if offset > 0 {
        file.seek(SeekFrom::Start(offset)).await?;
    }

    let chunks = stream::try_unfold((file, length, deletion), |(mut file, left, deletion)| async move {
        if left == 0 {
            return Ok(None);
        }
        let want = left.min(CHUNK_SIZE);
        // Sized up front: `read_to_end` into an empty Vec starts with tiny reads and grows it, each one a separate
        // blocking-pool round trip.
        let mut chunk = Vec::with_capacity(want as usize);
        let read = (&mut file).take(want).read_to_end(&mut chunk).await?;
        if read == 0 {
            return Ok(None);
        }

        Ok::<_, std::io::Error>(Some((chunk, (file, left - read as u64, deletion))))
    });

    Ok(Body::from_stream(chunks))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_are_read_as_binary_file_response_reads_them() {
        use ByteRange::{Part, Unsatisfiable, Whole};

        let cases = [
            ("bytes=0-99", Part(0, 99)),
            ("bytes=0-1", Part(0, 1)),
            ("BYTES=10-", Part(10, 99)),
            ("bytes=-30", Part(70, 99)),
            ("bytes=-300", Part(0, 99)),
            ("bytes=50-500", Part(50, 99)),
            ("bytes=100-100", Unsatisfiable),
            ("bytes=150-200", Unsatisfiable),
            ("bytes=150-", Whole),
            ("bytes=-0", Whole),
            ("bytes=5-2", Whole),
            ("bytes=0-1,5-6", Whole),
            ("items=0-1", Whole),
            ("bytes=-", Whole),
            ("bytes= 0-1", Whole),
        ];
        for (range, expected) in cases {
            assert_eq!(byte_range(range, 100), expected, "{range}");
        }

        // An empty file: PHP's last byte is -1.
        assert_eq!(byte_range("bytes=0-", 0), Whole);
        assert_eq!(byte_range("bytes=-5", 0), Whole);
        assert_eq!(byte_range("bytes=0-5", 0), Unsatisfiable);
    }

    #[test]
    fn disposition_matches_symfony() {
        let value = |name: &str| disposition("inline", name, None).unwrap().to_str().unwrap().to_owned();

        assert_eq!(value("full.mp3"), "inline; filename=full.mp3");
        assert_eq!(value("Back In Black.ogg"), "inline; filename=\"Back In Black.ogg\"");
        assert_eq!(value("say \"hi\".mp3"), "inline; filename=\"say \\\"hi\\\".mp3\"");
        assert_eq!(
            value("Sigur Rós – 100%.flac"),
            "inline; filename=\"Sigur R_s _ 100_.flac\"; filename*=utf-8''Sigur%20R%C3%B3s%20%E2%80%93%20100%25.flac"
        );
    }

    #[test]
    fn sendfile_headers_take_the_type_from_the_extension() {
        assert_eq!(extension_content_type("/music/a.b/Song.MP3"), "audio/MP3");
        assert_eq!(extension_content_type("/music/a.b/song"), "audio/");
        assert_eq!(
            quoted_disposition("/music/Sigur Rós.mp3"),
            "inline; filename=\"Sigur Rós.mp3\""
        );
    }
}
