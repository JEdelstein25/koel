//! koel's shared helpers: the functions of app/Helpers.php and the classes in app/Helpers.
//!
//! Helpers.php functions that need services live with those services instead: `koel_build_id`
//! in `app::services::build_identifier`, `koel_branding` in `app::services::setting_service`,
//! `collect_sso_providers` with licensing and SSO, and the plugin hooks (`add_action`,
//! `do_action`, `add_filter`, `apply_filters`, `remove_action`, `remove_filter`) in `app::hooks`.
//! `rescue_if` and `rescue_unless` have no Rust counterpart: callers handle the `Result` instead.

use std::fmt::Display;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use md5::{Digest, Md5};
use sha2::Sha256;

use crate::config::koel::{ImageStorage, Koel, SUPPORTED_MIME_TYPES};
use crate::config::services::Gravatar;

pub mod encoding;
mod html_entities;
mod html_entities_table;
mod identifiers;
pub mod lucene_query;
pub mod mbid_reader;
pub(crate) mod php;
pub mod php_date;
pub mod query_string_parser;
pub mod sort_title;
pub mod synced_lyrics_converter;
mod timezone_abbreviations;
pub mod timezone_identifiers;
mod title_case_table;

pub use html_entities::html_entity_decode;
pub use identifiers::{TestableIdentifier, Ulid, Uuid};

/// The user agent koel sends when it scrapes web pages, such as lyrics sites.
pub const HTTP_USER_AGENT: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/146.0.0.0 Safari/537.36";

/// The URL of a static file: under `CDN_URL` when it's set, otherwise under the asset URL, which
/// is `ASSET_URL` or the host the request came in on (as `https` when `FORCE_HTTPS` is on).
pub fn static_url(name: Option<&str>) -> String {
    let name = name.unwrap_or_default();
    let config = laravel::config();
    let koel = config.section::<Koel>();
    let cdn_url = koel.cdn_url.as_deref().unwrap_or_default().trim_matches(['/', ' ']);

    if php::truthy(cdn_url) {
        return format!("{cdn_url}/{}", php::trim(name.trim_start_matches('/')));
    }

    php::trim(&asset_under(name, koel.asset_url.as_deref())).to_owned()
}

/// Laravel's `asset()`: a full URL comes back unchanged, and a path joins the asset root
/// (`ASSET_URL`, else the URL the request came in on).
pub fn asset(path: &str) -> String {
    asset_under(path, laravel::config().section::<Koel>().asset_url.as_deref())
}

fn asset_under(path: &str, asset_url: Option<&str>) -> String {
    if is_valid_url(path) {
        return path.to_owned();
    }

    let root = match asset_url {
        Some(asset_url) => asset_url.to_owned(),
        // PHP's asset() formats this root with the scheme `ForceHttps` forces; ASSET_URL stays as set...
        None => crate::http::url("/"),
    };
    let root = if root.contains("index.php") {
        root.replace("/index.php", "")
    } else {
        root
    };

    format!("{}/{}", root.trim_end_matches('/'), path.trim_matches('/'))
}

/// Laravel's `UrlGenerator::isValidUrl`. Its fallback, PHP's `FILTER_VALIDATE_URL`, accepts a
/// scheme followed by `//` and an authority; this checks that shape.
fn is_valid_url(path: &str) -> bool {
    const PREFIXES: [&str; 7] = ["#", "//", "http://", "https://", "mailto:", "tel:", "sms:"];

    if PREFIXES.iter().any(|prefix| path.starts_with(prefix)) {
        return true;
    }

    let Some((scheme, rest)) = path.split_once("://") else {
        return false;
    };

    scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        && !rest.is_empty()
        && !rest.starts_with('/')
        && !path.chars().any(char::is_whitespace)
}

/// The URL of the application on the host the request came in on, with a trailing slash (as
/// `https` when `FORCE_HTTPS` is on, as PHP's `url('/')` is).
pub fn base_url() -> String {
    format!("{}/", crate::http::url("/").trim_end_matches('/'))
}

/// A URL under `APP_URL`, whatever host the request came in on. Use it for links that leave the
/// request, such as in emails, so a forged `Host` header can't redirect them.
pub fn app_url(path: &str) -> String {
    format!(
        "{}/{}",
        laravel::config().app.url.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

/// The URL of a page of the Vue app: a plain path with clean URLs, otherwise a `#/` route.
pub fn client_url(path: &str) -> String {
    let path = path.trim_start_matches('/');

    if laravel::config().section::<Koel>().clean_urls_enabled {
        app_url(path)
    } else {
        app_url(&format!("#/{path}"))
    }
}

/// PHP's `public_path()`: the repository's `public` directory, which the frontend build, stored
/// images and the legacy app's static files share. The Rust app lives in `rust/`, so that's its
/// base path's sibling, not Laravel Rust's `config.app.public_path`. Set `APP_BASE_PATH` to move
/// it; when the app moves to the repository root (#11), this becomes `base_path.join("public")`.
pub fn public_path() -> PathBuf {
    public_directory(&laravel::config().app.base_path)
}

/// PHP's `storage_path()`: the repository's `storage` directory, which the PHP app's logs share,
/// next to [`public_path`]'s `public` (not Laravel Rust's `rust/storage`).
pub fn storage_path() -> PathBuf {
    laravel::config().app.base_path.join("../storage")
}

/// PHP's `resource_path($path)`: under the repository's `resources` directory (the frontend's
/// assets), next to [`public_path`]'s `public` (not Laravel Rust's `rust/resources`).
pub fn resource_path(path: &str) -> String {
    laravel::config()
        .app
        .base_path
        .join("../resources")
        .join(path)
        .to_string_lossy()
        .into_owned()
}

/// The public directory of an app based in `base_path`; see [`public_path`].
pub fn public_directory(base_path: &Path) -> PathBuf {
    // `join("..")`, not `parent()`: the base path may be relative, such as `.`...
    base_path.join("../public")
}

/// The path of a stored image in the public directory, or `None` without a file name. Creates
/// the image directory when `ensure_directory_exists` is set.
///
/// # Errors
///
/// Fails when the directory can't be created.
pub fn image_storage_path(file_name: Option<&str>, ensure_directory_exists: bool) -> std::io::Result<Option<PathBuf>> {
    let Some(file_name) = file_name.filter(|name| php::truthy(name)) else {
        return Ok(None);
    };

    let config = laravel::config();
    let path = join(
        public_path(),
        &format!("{}/{file_name}", config.section::<Koel>().image_storage_dir),
    );

    if ensure_directory_exists && let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    Ok(Some(path))
}

/// The public URL of a stored image, or `None` without a file name: under `IMAGE_STORAGE_URL`
/// when it's set (with the key prefix on a remote disk), otherwise a static URL under the image
/// directory.
pub fn image_storage_url(file_name: Option<&str>) -> Option<String> {
    let file_name = file_name.filter(|name| php::truthy(name))?;
    let config = laravel::config();
    let disk = config.section::<ImageStorage>();

    Some(match disk.url.as_deref().filter(|url| php::truthy(url)) {
        Some(url) => {
            let path = if disk.driver == "local" || disk.prefix.is_empty() {
                file_name.trim_start_matches('/').to_owned()
            } else {
                format!(
                    "{}/{}",
                    disk.prefix.trim_end_matches(['/', '\\']),
                    file_name.trim_start_matches(['/', '\\'])
                )
            };

            format!("{}/{}", url.trim_end_matches('/'), path.trim_start_matches('/'))
        }
        None => static_url(Some(&format!(
            "{}/{file_name}",
            config.section::<Koel>().image_storage_dir
        ))),
    })
}

/// A path under `ARTIFACTS_PATH`, where transcodes, podcast episodes, and downloads are kept.
/// Creates the directory (the path itself when it ends with a slash, otherwise its parent) when
/// `ensure_directory_exists` is set.
///
/// # Errors
///
/// Fails when the directory can't be created.
pub fn artifact_path(sub_path: Option<&str>, ensure_directory_exists: bool) -> std::io::Result<PathBuf> {
    let root = laravel::config().section::<Koel>().artifacts_path.clone();
    let mut path = root.to_string_lossy().into_owned();

    if !path.ends_with('/') {
        path.push('/');
    }

    if let Some(sub_path) = sub_path.filter(|sub_path| php::truthy(sub_path)) {
        path.push_str(sub_path.trim_start_matches('/'));
    }

    let path = PathBuf::from(path);

    if ensure_directory_exists {
        let directory = if path.to_string_lossy().ends_with('/') {
            Some(path.as_path())
        } else {
            path.parent()
        };

        if let Some(directory) = directory {
            std::fs::create_dir_all(directory)?;
        }
    }

    Ok(path)
}

/// Appends `path` to `base` the way PHP concatenates paths: a leading slash doesn't make it
/// absolute.
fn join(base: PathBuf, path: &str) -> PathBuf {
    let mut joined = base.to_string_lossy().trim_end_matches('/').to_owned();
    joined.push('/');
    joined.push_str(path.trim_start_matches('/'));

    PathBuf::from(joined)
}

/// koel's version, such as `v10.0.0`, from the repository's `.version` file.
pub fn koel_version() -> &'static str {
    include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../.version")).trim()
}

/// The user agent koel identifies itself with to APIs, such as MusicBrainz.
pub fn koel_user_agent() -> String {
    let app = &laravel::config().app;

    format!("{}/{}( {} )", app.name, koel_version(), app.url)
}

/// The Gravatar URL for an email, identified by the SHA-256 hash of the trimmed, lowercased
/// address.
pub fn gravatar(email: &str, size: u32) -> String {
    let config = laravel::config();
    let gravatar = config.section::<Gravatar>();
    let hash = lower_hex(&Sha256::digest(email.trim().to_lowercase().as_bytes()));

    format!(
        "{}/{hash}?s={size}&d={}",
        gravatar.url,
        php::urlencode(&gravatar.default)
    )
}

/// The URL of a user's avatar: a full URL as is, a stored image's URL, or their Gravatar.
pub fn avatar_or_gravatar(avatar: Option<&str>, email: &str) -> String {
    match avatar.filter(|avatar| php::truthy(avatar)) {
        None => gravatar(email, 192),
        Some(avatar) if avatar.starts_with("http://") || avatar.starts_with("https://") => avatar.to_owned(),
        Some(avatar) => image_storage_url(Some(avatar)).unwrap_or_default(),
    }
}

/// Whether a mailer that actually sends mail is configured. Not bulletproof, but right in most
/// cases.
pub fn mailer_configured() -> bool {
    let mailer = &laravel::config().mail.default;

    php::truthy(mailer) && mailer != "log" && mailer != "array"
}

/// A file's modification time in Unix seconds, or the current time when it can't be read.
pub fn get_mtime(path: impl AsRef<Path>) -> i64 {
    let modified = std::fs::metadata(path).and_then(|metadata| metadata.modified());

    unix_seconds(modified.unwrap_or_else(|_| SystemTime::now()))
}

fn unix_seconds(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_secs()).unwrap_or(i64::MAX),
        Err(before) => -i64::try_from(before.duration().as_secs()).unwrap_or(i64::MAX),
    }
}

/// A fast hash for identifiers that need no cryptographic strength. Not for secrets.
pub fn simple_hash(value: Option<&str>) -> String {
    lower_hex(&Md5::digest(format!("koel-hash:{}", value.unwrap_or_default())))
}

pub(crate) fn lower_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A cache key made of its parts, as in `cache_key(&[&"artist mbid", &name])`.
pub fn cache_key(parts: &[&dyn Display]) -> String {
    let joined = parts.iter().map(ToString::to_string).collect::<Vec<_>>().join(".");

    simple_hash(Some(&joined))
}

/// Whether a file is an image, by its leading bytes, as PHP's `exif_imagetype` decides. False
/// when the file can't be read.
pub fn is_image(path: impl AsRef<Path>) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut reader = BufReader::new(file);
    let mut head = Vec::with_capacity(4096);

    if (&mut reader).take(4096).read_to_end(&mut head).is_err() {
        return false;
    }

    image_type::matches_signature(&head)
        || image_type::is_wbmp(&head)
        || (head.len() >= 12 && image_type::is_xbm(head.as_slice().chain(reader)))
}

mod image_type {
    use std::io::BufRead;

    /// Every type `php_getimagetype` recognizes by its leading bytes, in the order it checks
    /// them.
    pub(super) fn matches_signature(head: &[u8]) -> bool {
        const THREE_BYTES: [&[u8]; 6] = [b"GIF", b"\xFF\xD8\xFF", b"FWS", b"CWS", b"8BP", b"\xFF\x4F\xFF"];
        const FOUR_BYTES: [&[u8]; 4] = [b"II*\0", b"MM\0*", b"FORM", b"\0\0\x01\0"];

        if head.len() < 3 {
            return false;
        }
        if THREE_BYTES.iter().any(|signature| head.starts_with(signature)) {
            return true;
        }
        if head.starts_with(b"\x89PN") {
            return head.starts_with(b"\x89PNG\r\n\x1a\n");
        }
        if head.starts_with(b"BM") {
            return true;
        }
        if head.starts_with(b"RIF") {
            return head.len() >= 12 && &head[8..12] == b"WEBP";
        }
        if FOUR_BYTES.iter().any(|signature| head.starts_with(signature)) {
            return true;
        }

        head.starts_with(b"\0\0\0\x0CjP  \r\n\x87\n") || is_avif(head)
    }

    /// An ISO-BMFF file whose `ftyp` box names the `avif` or `avis` brand.
    fn is_avif(head: &[u8]) -> bool {
        if head.len() < 16 || &head[4..8] != b"ftyp" {
            return false;
        }

        let size = usize::try_from(u32::from_be_bytes([head[0], head[1], head[2], head[3]])).unwrap_or(0);
        let end = size.min(head.len());
        let is_avif_brand = |brand: &[u8]| brand == b"avif" || brand == b"avis";

        is_avif_brand(&head[8..12])
            || (16..end)
                .step_by(4)
                .any(|at| at + 4 <= end && is_avif_brand(&head[at..at + 4]))
    }

    /// `php_get_wbmp`: type 0, a header, and a width and height between 1 and 2048.
    pub(super) fn is_wbmp(head: &[u8]) -> bool {
        let mut bytes = head.iter().copied();

        if bytes.next() != Some(0) {
            return false;
        }

        loop {
            match bytes.next() {
                None => return false,
                Some(byte) if byte & 0x80 == 0 => break,
                Some(_) => {}
            }
        }

        let mut dimension = || -> Option<u32> {
            let mut value = 0u32;
            loop {
                let byte = bytes.next()?;
                value = (value << 7) | u32::from(byte & 0x7F);
                if value > 2048 {
                    return None;
                }
                if byte & 0x80 == 0 {
                    return Some(value);
                }
            }
        };

        matches!((dimension(), dimension()), (Some(width), Some(height)) if width > 0 && height > 0)
    }

    /// `php_get_xbm`: `#define <name>_width <n>` and `#define <name>_height <n>` lines, both
    /// non-zero.
    pub(super) fn is_xbm(reader: impl BufRead) -> bool {
        let (mut width, mut height) = (0i64, 0i64);

        for line in reader.split(b'\n') {
            let Ok(line) = line else { break };
            let Some(rest) = line.strip_prefix(b"#define") else {
                continue;
            };
            let rest = String::from_utf8_lossy(rest);
            let mut parts = rest.trim_start().splitn(2, char::is_whitespace);
            let (Some(name), Some(value)) = (parts.next(), parts.next()) else {
                continue;
            };
            let Some(value) = super::php::leading_int(value) else {
                continue;
            };

            match name.rfind('_').map(|at| &name[at..]) {
                Some("_width") => width = value,
                Some("_height") => height = value,
                _ => {}
            }
        }

        width != 0 && height != 0
    }
}

/// The file extensions of every supported audio format, lowercased, without duplicates.
pub fn collect_accepted_audio_extensions() -> Vec<String> {
    let mut extensions: Vec<&str> = Vec::new();

    for extension in SUPPORTED_MIME_TYPES
        .iter()
        .flat_map(|(_, extensions)| extensions.iter())
    {
        if !extensions.contains(extension) {
            extensions.push(extension);
        }
    }

    extensions.into_iter().map(str::to_lowercase).collect()
}

/// The `ffmpeg` executable on `PATH`, if any.
pub fn find_ffmpeg_path() -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|directory| directory.join("ffmpeg"))
        .find(|path| {
            path.metadata()
                .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
        })
}

/// Blade's `@json`: PHP's `json_encode` with `JSON_HEX_TAG | JSON_HEX_APOS | JSON_HEX_AMP |
/// JSON_HEX_QUOT`, so the JSON can't end the `<script>` it is written into.
pub fn blade_json(value: &serde_json::Value) -> String {
    let json = json_encode(value);
    let mut out = String::with_capacity(json.len());
    let mut in_string = false;
    let mut characters = json.chars();
    while let Some(character) = characters.next() {
        match character {
            '"' => {
                in_string = !in_string;
                out.push('"');
            }
            '\\' if in_string => match characters.next() {
                Some('"') => out.push_str("\\u0022"),
                Some(escaped) => {
                    out.push('\\');
                    out.push(escaped);
                }
                None => out.push('\\'),
            },
            '<' if in_string => out.push_str("\\u003C"),
            '>' if in_string => out.push_str("\\u003E"),
            '&' if in_string => out.push_str("\\u0026"),
            '\'' if in_string => out.push_str("\\u0027"),
            character => out.push(character),
        }
    }
    out
}

/// PHP's `json_encode($value)` with its default flags, which is how Eloquent's JSON casts write a
/// column: `/` escaped as `\/`, every non-ASCII character as a `\u` escape, and floats as PHP
/// prints them ([`php::float_repr`]): with no fractional part written as integers (`7.0` is `7`),
/// since `JSON_PRESERVE_ZERO_FRACTION` is off, and small or large ones as `1.0e-5`.
pub fn json_encode(value: &serde_json::Value) -> String {
    let buffer = serde_json::to_vec(value).expect("a JSON value serializes");
    let text = String::from_utf8(buffer).expect("serde_json writes UTF-8");

    // Outside strings, JSON is ASCII without `/`, so this only escapes characters inside strings...
    let mut json = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();
    let (mut in_string, mut escaped) = (false, false);
    while let Some(character) = characters.next() {
        if !in_string && (character == '-' || character.is_ascii_digit()) {
            // ...and rewrites the floats among the numbers.
            let mut number = String::from(character);
            while let Some(&next) = characters
                .peek()
                .filter(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'))
            {
                number.push(next);
                characters.next();
            }
            match number.contains(['.', 'e', 'E']).then(|| number.parse::<f64>()) {
                Some(Ok(float)) => json.push_str(&php::float_repr(float, None, 'e')),
                _ => json.push_str(&number),
            }
            continue;
        }
        match character {
            '"' if !escaped => in_string = !in_string,
            '\\' if in_string && !escaped => {
                escaped = true;
                json.push(character);
                continue;
            }
            _ => {}
        }
        escaped = false;
        match character {
            '/' => json.push_str("\\/"),
            character if character.is_ascii() => json.push(character),
            character => {
                for unit in character.encode_utf16(&mut [0; 2]) {
                    json.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    json
}
