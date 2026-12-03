//! What runs after every write of a model, as PHP's model observers do: the audit trail of
//! owen-it/laravel-auditing (config/audit.php) and the search index (Laravel Scout).
//!
//! It also deletes the image files a write leaves behind, as PHP's `ModelImageObserver` does
//! ([`Written::IMAGES`]).
//!
//! All three listen to the `Created`, `Updated` and `Deleted` events of the models [`listen`]
//! registers, at dispatch, so an audit row commits or rolls back with the write, as PHP's
//! synchronous observers do. Writes without events, such as `quietly()`, `without_events`, bulk
//! query writes, `insert` and `upsert`, skip both, as PHP's quiet saves and query builder writes
//! do.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock};

use laravel::db::{self, Value};
use laravel::event::{Dispatcher, Event};
use laravel::http::Request;
use laravel::model::{Changes, Created, Deleted, Model, Updated, create};

use super::{Album, Artist, Audit, Playlist, PlaylistFolder, Podcast, RadioStation, Setting, Song, User};
use crate::config::koel::Koel;
use crate::media::image::{ModelImage, delete_model_image};

/// A model whose writes run koel's write hook.
pub trait Written: Model + Send + Sync + 'static {
    /// Whether PHP's model is `Auditable`. Its audits name it by its morph name.
    const AUDITED: bool = false;

    /// The columns PHP's `$auditExclude` leaves out of the audit. The timestamps are always left
    /// out (`audit.timestamps` is `false`).
    const AUDIT_EXCLUDE: &'static [&'static str] = &[];

    /// The order a created audit lists the attributes in, when it isn't column order: the order
    /// PHP's create sets them, then the generated key. Columns not listed follow in column order.
    const CREATED_ORDER: &'static [&'static str] = &[];

    /// The only attributes a created audit of `self` lists, in order, when PHP's create sets some
    /// columns and leaves the rest to their defaults, which its audit then leaves out. `None` lists
    /// every auditable column, in [`CREATED_ORDER`](Self::CREATED_ORDER).
    fn created_attributes(&self) -> Option<&'static [&'static str]> {
        None
    }

    /// The date-time columns PHP sets to a Carbon without casting them, such as `now()` into an
    /// uncast column. PHP's audit holds the Carbon itself, which its JSON writes as ISO 8601 in UTC
    /// with microseconds, so a created audit and an update's new values list them so.
    const CARBON_SET: &'static [&'static str] = &[];

    /// The image columns whose old file goes when a write changes them or deletes the model.
    /// Album's and Artist's are in `library_writes`, with the rest of their observers' rules.
    const IMAGES: &'static [ModelImage] = &[];

    /// koel's own index work after a write, beyond Laravel Rust's: none so far. Laravel Rust syncs
    /// each searchable model ([`search`](super::search)) after its write commits, as Scout's
    /// observer does, and koel's `database` engine has no index to sync, so this stays a no-op
    /// until an engine needs more than that sync.
    fn index(_write: Write<'_, Self>) -> impl Future<Output = laravel::Result<()>> + Send {
        async { Ok(()) }
    }
}

/// A write that [`Written::index`] receives.
pub enum Write<'a, M> {
    Created(&'a M),
    Updated(&'a M, &'a Changes<M>),
    Deleted(&'a M),
}

impl Written for Album {
    const AUDITED: bool = true;

    /// `Album::getOrCreate`'s `firstOrCreate` sets these, then the ULID.
    fn created_attributes(&self) -> Option<&'static [&'static str]> {
        Some(&["artist_id", "artist_name", "user_id", "name", "id"])
    }
}

impl Written for Artist {
    const AUDITED: bool = true;

    /// `Artist::getOrCreate` creates it with these, then the ULID.
    fn created_attributes(&self) -> Option<&'static [&'static str]> {
        Some(&["user_id", "name", "id"])
    }
}

impl Written for Song {
    const AUDITED: bool = true;

    /// A scanned song: `SongService::createOrUpdateSongFromScan` creates it from
    /// `ScanInformation::toArray()` without the keys it forgets, then the album, artist, owner
    /// and visibility, then SongObserver's path hash and the UUID. Episodes and S3 Lambda songs,
    /// which PHP creates with other attributes, list every column.
    fn created_attributes(&self) -> Option<&'static [&'static str]> {
        const SCANNED: &[&str] = &[
            "title",
            "title_sort",
            "mbid",
            "track",
            "track_label",
            "disc",
            "year",
            "lyrics",
            "length",
            "path",
            "hash",
            "mtime",
            "mime_type",
            "file_size",
            "album_id",
            "artist_id",
            "album_name",
            "artist_name",
            "owner_id",
            "is_public",
            "path_hash",
            "id",
        ];

        (self.podcast_id.is_none() && self.storage != crate::enums::SongStorageType::S3Lambda).then_some(SCANNED)
    }
}

impl Written for Playlist {
    const AUDITED: bool = true;
    // `Playlist::query()->create(['name' => .., 'description' => .., 'rules' => .., 'cover' => ..])`,
    // then the UUID.
    const CREATED_ORDER: &'static [&'static str] = &["name", "description", "rules", "cover", "id"];
    const IMAGES: &'static [ModelImage] = &[ModelImage {
        column: "cover",
        has_thumbnail: false,
    }];
}

impl Written for PlaylistFolder {
    const AUDITED: bool = true;
    // `$user->playlistFolders()->create(['name' => .., 'parent_id' => ..])`, then `user_id` and the
    // UUID.
    const CREATED_ORDER: &'static [&'static str] = &["name", "parent_id", "user_id", "id"];
}

impl Written for RadioStation {
    const AUDITED: bool = true;
    // `$user->radioStations()->create([...])` in `RadioService::createRadioStation`'s order, then
    // `user_id` and the ULID.
    const CREATED_ORDER: &'static [&'static str] = &[
        "url",
        "name",
        "logo",
        "description",
        "is_public",
        "homepage_url",
        "user_id",
        "id",
    ];
    const IMAGES: &'static [ModelImage] = &[ModelImage {
        column: "logo",
        has_thumbnail: false,
    }];
}

impl Written for Setting {
    const AUDITED: bool = true;
    // `Setting::set` is `updateOrCreate(['key' => .., 'organization_id' => ..], compact('value'))`.
    const CREATED_ORDER: &'static [&'static str] = &["key", "organization_id", "value", "id"];
}

impl Written for User {
    const AUDITED: bool = true;
    const AUDIT_EXCLUDE: &'static [&'static str] = &["password", "remember_token", "invitation_token"];
    // Neither has a cast in PHP: inviting sets `now()` to one, accepting to the other.
    const CARBON_SET: &'static [&'static str] = &["invited_at", "invitation_accepted_at"];

    /// PHP creates users two ways, each setting its own columns, then the organization (the
    /// relation's key), then UserObserver's public ID and Subsonic key: `UserInvitationService`
    /// invites one with an invitation token, and `UserService::createUser` creates everyone else
    /// (from the user form or SSO), with the avatar and SSO columns even when they're null.
    fn created_attributes(&self) -> Option<&'static [&'static str]> {
        const INVITED: &[&str] = &[
            "name",
            "email",
            "invited_by_id",
            "invited_at",
            "organization_id",
            "public_id",
            "subsonic_api_key",
            "subsonic_api_key_hash",
            "id",
        ];
        const CREATED: &[&str] = &[
            "name",
            "email",
            "avatar",
            "sso_id",
            "sso_provider",
            "organization_id",
            "public_id",
            "subsonic_api_key",
            "subsonic_api_key_hash",
            "id",
        ];

        Some(if self.invitation_token.is_some() {
            INVITED
        } else {
            CREATED
        })
    }
    const IMAGES: &'static [ModelImage] = &[ModelImage {
        column: "avatar",
        has_thumbnail: false,
    }];
}

impl Written for Podcast {}

/// Registers the write hook for every [`Written`] model, and the library write rules that run
/// after a write.
pub fn listen(events: &mut Dispatcher) {
    super::library_writes::listen(events);
    on::<Album>(events);
    on::<Artist>(events);
    on::<Song>(events);
    on::<Playlist>(events);
    on::<PlaylistFolder>(events);
    on::<RadioStation>(events);
    on::<Setting>(events);
    on::<User>(events);
    on::<Podcast>(events);
}

fn on<M: Written>(events: &mut Dispatcher) {
    events
        .listen_at_dispatch(created::<M>)
        .listen_at_dispatch(updated::<M>)
        .listen_at_dispatch(deleted::<M>);
}

async fn created<M: Written>(event: Event<Created<M>>) -> laravel::Result<()> {
    let model = &event.model;
    let mut attributes = attributes(model);
    for (column, value) in &mut attributes {
        carbon_json::<M>(column, value);
    }
    let order = model.created_attributes();
    if let Some(order) = order {
        attributes.retain(|(column, _)| order.contains(column));
    }
    for (column, value) in &mut attributes {
        if let Some(set) = set_value(column) {
            *value = set;
        }
    }
    let order = order.unwrap_or(M::CREATED_ORDER);
    attributes.sort_by_key(|(column, _)| order.iter().position(|listed| listed == column).unwrap_or(usize::MAX));
    audit(model, "created", Vec::new(), attributes).await?;

    M::index(Write::Created(model)).await
}

async fn updated<M: Written>(event: Event<Updated<M>>) -> laravel::Result<()> {
    let (mut old, mut new): (Vec<_>, Vec<_>) = event
        .changes
        .iter()
        .filter(|change| auditable::<M>(change.column))
        .map(|change| {
            let mut new = php_value(&change.new);
            carbon_json::<M>(change.column, &mut new);
            ((change.column, php_value(&change.old)), (change.column, new))
        })
        .unzip();
    // A column PHP counted as changed lists the value PHP set, even when the database kept the
    // value it had.
    for field in M::META.columns.iter().filter(|field| auditable::<M>(field.name)) {
        let Some(set) = set_value(field.name) else { continue };
        match new.iter_mut().find(|(column, _)| *column == field.name) {
            Some((_, value)) => *value = set,
            None => {
                old.push((field.name, php_value(&(field.value)(&event.model))));
                new.push((field.name, set));
            }
        }
    }
    audit(&event.model, "updated", old, new).await?;

    let replaced: Vec<(Option<String>, ModelImage)> = event
        .changes
        .iter()
        .filter_map(|change| {
            let image = M::IMAGES.iter().find(|image| image.column == change.column)?;
            Some((text(&change.old), *image))
        })
        .collect();
    for (file_name, image) in replaced {
        delete_model_image(file_name.as_deref(), image).await;
    }

    M::index(Write::Updated(&event.model, &event.changes)).await
}

async fn deleted<M: Written>(event: Event<Deleted<M>>) -> laravel::Result<()> {
    let model = &event.model;
    audit(model, "deleted", attributes(model), Vec::new()).await?;

    let images: Vec<(Option<String>, ModelImage)> = M::IMAGES
        .iter()
        .map(|image| {
            let field = M::META.columns.iter().find(|field| field.name == image.column);
            (field.and_then(|field| text(&(field.value)(model))), *image)
        })
        .collect();
    for (file_name, image) in images {
        delete_model_image(file_name.as_deref(), image).await;
    }

    M::index(Write::Deleted(model)).await
}

tokio::task_local! {
    static REQUEST: AuditedRequest;
    static SET_VALUES: Vec<(&'static str, serde_json::Value)>;
}

/// Runs `write` with the values PHP's model would hold for these columns where the database keeps
/// another one, such as a song's full getID3 length, which PDO stores to 14 digits. The write's
/// audit lists them as PHP's does: as the new value, and as a change even when the stored value
/// stays the same, because Eloquent counted it as one.
pub async fn with_set_values<F: Future>(values: Vec<(&'static str, serde_json::Value)>, write: F) -> F::Output {
    SET_VALUES.scope(values, write).await
}

fn set_value(column: &str) -> Option<serde_json::Value> {
    SET_VALUES
        .try_with(|values| {
            values
                .iter()
                .find(|(name, _)| *name == column)
                .map(|(_, value)| value.clone())
        })
        .ok()
        .flatten()
}

/// What an audit records about the request that made the change: PHP's URL, IP address and user
/// agent resolvers.
#[derive(Clone, Debug)]
pub struct AuditedRequest {
    /// `Request::fullUrl()`.
    pub url: String,
    /// `Request::ip()`, as PHP spells it ([`php_client_ip`](crate::http::client_ip::php_client_ip)).
    pub ip_address: String,
    /// The `User-Agent` header, or empty.
    pub user_agent: String,
}

impl AuditedRequest {
    pub fn of(request: &Request) -> Self {
        Self {
            url: php_full_url(request),
            ip_address: crate::http::client_ip::php_client_ip(request),
            user_agent: request.header("user-agent").unwrap_or_default().to_owned(),
        }
    }

    /// The request the current task's writes are audited for, if any, for work that continues
    /// elsewhere (`scanning::thread::run`).
    pub fn current() -> Option<Self> {
        REQUEST.try_with(Clone::clone).ok()
    }

    /// Runs `future` as part of this request, so its model writes are audited. Writes outside
    /// any request, such as in commands and queued jobs, aren't, as PHP's `audit.console` is
    /// `false`.
    pub async fn scope<F: Future>(self, future: F) -> F::Output {
        REQUEST.scope(self, future).await
    }
}

/// Audits an update written with a query rather than the model's own update, as PHP audits the
/// `save()` it stands for: `old` and `new` are the dirty attributes PHP's audit lists, in the order
/// it lists them.
///
/// # Errors
///
/// Fails when the audit can't be written.
pub async fn audit_update<M: Written>(
    model: &M,
    old: Vec<(&str, serde_json::Value)>,
    new: Vec<(&str, serde_json::Value)>,
) -> laravel::Result<()> {
    write_audit(model, "updated", old, new).await
}

/// Adds the audit row PHP's `Auditor` writes for `event`.
async fn audit<M: Written>(
    model: &M,
    event: &str,
    mut old: Vec<(&str, serde_json::Value)>,
    mut new: Vec<(&str, serde_json::Value)>,
) -> laravel::Result<()> {
    if !audited::<M>() {
        return Ok(());
    }
    // A created audit lists the attributes in the order the create set them (`CREATED_ORDER`); the
    // others in the order of the loaded row's columns.
    if event != "created" {
        let order = column_order::<M>().await?;
        old.sort_by_key(|(column, _)| position(&order, column));
        new.sort_by_key(|(column, _)| position(&order, column));
    }

    write_audit(model, event, old, new).await
}

/// Whether a write of `M` is audited now: PHP audits the model, auditing is on, and the write is part
/// of a request.
fn audited<M: Written>() -> bool {
    M::AUDITED && laravel::config().section::<Koel>().auditing_enabled && REQUEST.try_with(|_| ()).is_ok()
}

/// Adds the audit row with the attributes in the order given.
async fn write_audit<M: Written>(
    model: &M,
    event: &str,
    old: Vec<(&str, serde_json::Value)>,
    new: Vec<(&str, serde_json::Value)>,
) -> laravel::Result<()> {
    if !audited::<M>() {
        return Ok(());
    }
    let Ok(request) = REQUEST.try_with(Clone::clone) else {
        return Ok(());
    };

    // koel's token guard puts the user's ID in the context when it finds the user, as PHP's
    // user resolver finds them through the `web` and `api` guards.
    let user_id = laravel::context::get::<i64>("user_id");
    let audit = create!(Audit {
        user_type: user_id.map(|_| User::META.morph.to_owned()),
        user_id,
        event,
        auditable_type: M::META.morph,
        auditable_id: key(model),
        old_values: json_object(&old),
        new_values: json_object(&new),
        url: request.url,
        user_agent: request.user_agent,
        tags: None,
    })
    .await?;

    audit.store_ip_address(Some(&request.ip_address)).await
}

/// Whether PHP audits `column`: every column but the timestamps (Eloquent's `created_at` and
/// `updated_at` for every model) and the excluded ones.
fn auditable<M: Written>(column: &str) -> bool {
    column != "created_at" && column != "updated_at" && !M::AUDIT_EXCLUDE.contains(&column)
}

/// Every auditable column of `model`, as a created or deleted audit lists them.
fn attributes<M: Written>(model: &M) -> Vec<(&'static str, serde_json::Value)> {
    M::META
        .columns
        .iter()
        .filter(|field| auditable::<M>(field.name))
        .map(|field| (field.name, php_value(&(field.value)(model))))
        .collect()
}

/// The model's table's columns in the database's order. PHP's model attributes come in that order
/// when it loads a row, and its updated and deleted audits list them so; the order differs by
/// engine, as later migrations add columns at the end or `after` another one.
async fn column_order<M: Written>() -> laravel::Result<Arc<Vec<String>>> {
    type Orders = Mutex<HashMap<(String, &'static str), Arc<Vec<String>>>>;
    static ORDERS: OnceLock<Orders> = OnceLock::new();

    let connection = db::default_connection()?;
    let key = (format!("{:?}", connection.driver()), M::META.table);
    let orders = ORDERS.get_or_init(Orders::default);
    if let Some(order) = orders.lock().expect("not poisoned").get(&key) {
        return Ok(order.clone());
    }

    let order: Arc<Vec<String>> = Arc::new(
        connection
            .schema()
            .columns(M::META.table)
            .await?
            .into_iter()
            .map(|column| column.name)
            .collect(),
    );
    orders.lock().expect("not poisoned").insert(key, order.clone());

    Ok(order)
}

/// Where `column` comes in `order`; columns it doesn't list come last.
fn position(order: &[String], column: &str) -> usize {
    order.iter().position(|name| name == column).unwrap_or(usize::MAX)
}

/// A text column's value.
fn text(value: &Value<'_>) -> Option<String> {
    match php_value(value) {
        serde_json::Value::String(text) => Some(text),
        _ => None,
    }
}

/// The model's key as `auditable_id` stores it: text.
fn key<M: Written>(model: &M) -> String {
    let name = M::META.key.name();
    let field = M::META
        .columns
        .iter()
        .find(|field| field.name == name)
        .expect("a model's key is one of its columns");

    match php_value(&(field.value)(model)) {
        serde_json::Value::String(text) => text,
        other => other.to_string(),
    }
}

/// A stored value the way PHP holds it as a raw model attribute: numbers stay numbers, times are
/// `Y-m-d H:i:s` text, and JSON columns are their text.
fn php_value(value: &Value<'_>) -> serde_json::Value {
    use serde_json::Value as Json;

    fn or_null<T>(value: Option<T>, convert: impl FnOnce(T) -> Json) -> Json {
        value.map_or(Json::Null, convert)
    }

    match value {
        Value::Boolean(value) => or_null(*value, Json::from),
        Value::SmallInteger(value) => or_null(*value, Json::from),
        Value::Integer(value) => or_null(*value, Json::from),
        Value::BigInteger(value) => or_null(*value, Json::from),
        Value::UnsignedInteger(value) => or_null(*value, Json::from),
        Value::Real(value) => or_null(*value, |value| Json::from(f64::from(value))),
        Value::Double(value) => or_null(*value, Json::from),
        Value::Text(value) => or_null(value.as_deref(), Json::from),
        Value::Binary(value) => or_null(value.as_deref(), |bytes| Json::from(String::from_utf8_lossy(bytes))),
        Value::Date(value) => or_null(*value, |date| Json::from(date.strftime("%Y-%m-%d").to_string())),
        Value::Time(value) => or_null(*value, |time| Json::from(time.strftime("%H:%M:%S").to_string())),
        Value::DateTime(value) => or_null(*value, |time| {
            Json::from(time.strftime("%Y-%m-%d %H:%M:%S").to_string())
        }),
        Value::Timestamp(value) => or_null(*value, |time| {
            Json::from(time.strftime("%Y-%m-%d %H:%M:%S").to_string())
        }),
        Value::Decimal(value) => or_null(value.as_deref(), |decimal| Json::from(decimal.to_string())),
        Value::Json(value) => or_null(value.as_ref(), |json| {
            serde_json::to_value(json).map_or(Json::Null, |json| Json::from(crate::helpers::json_encode(&json)))
        }),
        Value::Uuid(value) => or_null(*value, |uuid| Json::from(uuid.to_string())),
        Value::Ulid(value) => or_null(*value, |ulid| Json::from(ulid.to_string().to_lowercase())),
        Value::Vector(value) => or_null(value.as_deref(), |vector| Json::from(vector.to_vec())),
        _ => Json::Null,
    }
}

/// The text the Audit model's `json` cast stores for the attributes, in column order: PHP's
/// `json_encode`, which writes an empty array as `[]`.
/// Rewrites a [`Written::CARBON_SET`] column's `Y-m-d H:i:s` value as Carbon's JSON
/// (`2026-12-02T17:00:00.000000Z`); PHP's app timezone is UTC.
fn carbon_json<M: Written>(column: &str, value: &mut serde_json::Value) {
    if !M::CARBON_SET.contains(&column) {
        return;
    }
    if let Some(text) = value.as_str()
        && let Some((date, time)) = text.split_once(' ')
    {
        *value = serde_json::Value::from(format!("{date}T{time}.000000Z"));
    }
}

fn json_object(attributes: &[(&str, serde_json::Value)]) -> String {
    use crate::helpers::json_encode;

    if attributes.is_empty() {
        return "[]".to_owned();
    }

    let members: Vec<String> = attributes
        .iter()
        .map(|(column, value)| {
            format!(
                "{}:{}",
                json_encode(&serde_json::Value::from(*column)),
                json_encode(value)
            )
        })
        .collect();

    format!("{{{}}}", members.join(","))
}

/// Symfony's `Request::fullUrl()`: the URL without a trailing slash, and the query string with its
/// parameters sorted by name and encoded as RFC 3986 says (`normalizeQueryString`).
fn php_full_url(request: &Request) -> String {
    let url = request.url();
    let url = url.trim_end_matches('/');
    let Some(query) = request.uri().query().filter(|query| !query.is_empty()) else {
        return url.to_owned();
    };

    let mut parameters: Vec<(String, String)> = Vec::new();
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let (name, value) = (url_decode(name), url_decode(value));
        if name.is_empty() {
            continue;
        }
        // A later value replaces an earlier one, as PHP's `parse_str` does...
        parameters.retain(|(existing, _)| *existing != name);
        parameters.push((name, value));
    }
    if parameters.is_empty() {
        return url.to_owned();
    }
    parameters.sort_by(|left, right| left.0.cmp(&right.0));

    let query: Vec<String> = parameters
        .iter()
        .map(|(name, value)| format!("{}={}", raw_url_encode(name), raw_url_encode(value)))
        .collect();
    let question = if request.path() == "/" { "/?" } else { "?" };

    format!("{url}{question}{}", query.join("&"))
}

/// PHP's `urldecode`: `+` is a space and `%XX` a byte.
fn url_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => decoded.push(b' '),
            b'%' => match bytes.get(index + 1..index + 3).and_then(|hex| {
                let digit = |byte: u8| (byte as char).to_digit(16);
                Some(digit(hex[0])? * 16 + digit(hex[1])?)
            }) {
                Some(byte) => {
                    decoded.push(u8::try_from(byte).expect("two hex digits are a byte"));
                    index += 2;
                }
                None => decoded.push(b'%'),
            },
            byte => decoded.push(byte),
        }
        index += 1;
    }

    String::from_utf8_lossy(&decoded).into_owned()
}

/// PHP's `rawurlencode`: every byte but `A-Z a-z 0-9 - _ . ~` as `%XX`.
fn raw_url_encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}
