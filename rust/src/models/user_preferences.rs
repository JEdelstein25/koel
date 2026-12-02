//! A user's preferences, the `users.preferences` column (app/Values/User/UserPreferences.php,
//! app/Values/User/Preferences/* and app/Casts/UserPreferencesCast.php).
//!
//! The column holds JSON with one key per preference. Reading it fills a missing or `null` key
//! with its default and casts each value the way its PHP preference class does, failing where its
//! `assert()` would. `lastfm_session_key` and `listenbrainz_token` are Crypt-encrypted in the
//! column; one that doesn't decrypt reads as `None`. Writing it gives every key, in PHP's order.
//!
//! Extensions add preferences with [`register`] (PHP's `UserPreferences::register`). Each
//! application keeps its own registered preferences, so tests don't share them. A registered
//! preference joins the built-ins wherever all preferences are read: it is read from and written
//! to the column after them, set and checked by the preferences endpoint when it is customizable,
//! encrypted in the column when it says so, and shown in the user's JSON. Values for keys nobody
//! registered are dropped when the preferences are read or written.

use std::any::TypeId;
use std::sync::{Arc, PoisonError, RwLock};

use laravel::config::Section;
use laravel::crypt;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::config::koel::Streaming;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EqualizerPreset {
    pub id: Option<String>,
    pub name: Option<String>,
    pub preamp: f64,
    pub gains: Vec<f64>,
}

impl EqualizerPreset {
    pub fn default_preset() -> Self {
        Self {
            id: None,
            name: Some("Default".into()),
            preamp: 0.0,
            gains: vec![0.0; 10],
        }
    }

    /// `EqualizerPreset::tryFromArray`: an object with a non-empty string or null `id`, a
    /// non-blank string or null `name`, a numeric `preamp` and ten numeric `gains`.
    pub fn try_from_value(value: &Value) -> Option<Self> {
        let data = value.as_object()?;
        let id = match data.get("id") {
            None | Some(Value::Null) => None,
            Some(Value::String(id)) if !id.is_empty() => Some(id.clone()),
            Some(_) => return None,
        };
        let name = match data.get("name") {
            None | Some(Value::Null) => None,
            Some(Value::String(name)) if !name.trim().is_empty() => Some(name.clone()),
            Some(_) => return None,
        };
        let preamp = numeric(data.get("preamp")?)?;
        let gains = data
            .get("gains")?
            .as_array()
            .filter(|gains| gains.len() == 10)?
            .iter()
            .map(numeric)
            .collect::<Option<Vec<f64>>>()?;

        Some(Self {
            id,
            name,
            preamp,
            gains,
        })
    }
}

/// PHP's `is_numeric` followed by a `(float)` cast.
fn numeric(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => {
            let trimmed = text.trim_start_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
            let trimmed = trimmed.trim_end_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
            let finite = trimmed.parse::<f64>().ok().filter(|number| number.is_finite())?;
            let plain = trimmed
                .trim_start_matches(['+', '-'])
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'));
            plain.then_some(finite)
        }
        _ => None,
    }
}

/// PHP's `(string)` of a JSON value, for the casts that start from a string.
pub fn php_string(value: &Value) -> String {
    match value {
        Value::Null | Value::Bool(false) => String::new(),
        Value::Bool(true) => "1".into(),
        Value::Number(number) => match number.as_f64() {
            Some(float) if number.is_f64() && float.fract() == 0.0 && float.abs() < 1e15 => {
                format!("{}", float as i64)
            }
            _ => number.to_string(),
        },
        Value::String(text) => text.clone(),
        Value::Array(_) | Value::Object(_) => "Array".into(),
    }
}

/// `filter_var($value, FILTER_VALIDATE_BOOLEAN)`: the cast of boolean preferences.
pub fn php_bool(value: &Value) -> bool {
    match value {
        Value::Bool(value) => *value,
        Value::Array(_) | Value::Object(_) => false,
        value => matches!(
            php_string(value).trim().to_lowercase().as_str(),
            "1" | "true" | "on" | "yes"
        ),
    }
}

/// PHP's `(int)` of a JSON value.
pub fn php_int(value: &Value) -> i64 {
    match value {
        Value::Bool(value) => i64::from(*value),
        Value::Number(number) => number
            .as_i64()
            .unwrap_or_else(|| number.as_f64().map_or(0, |float| float as i64)),
        Value::String(text) => php_float_prefix(text).map_or(0, |float| float as i64),
        Value::Array(items) => i64::from(!items.is_empty()),
        Value::Object(_) => 1,
        Value::Null => 0,
    }
}

/// PHP's `(float)` of a JSON value, as `VolumePreference` casts.
pub fn php_float(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or_default(),
        Value::String(text) => php_float_prefix(text).unwrap_or_default(),
        value => php_int(value) as f64,
    }
}

/// The number a PHP numeric-prefix string starts with, as `(float)` reads it.
fn php_float_prefix(text: &str) -> Option<f64> {
    let text = text.trim_start_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
    let mut end = 0;
    let bytes = text.as_bytes();
    if matches!(bytes.first(), Some(b'+' | b'-')) {
        end = 1;
    }
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    if end < bytes.len() && bytes[end] == b'.' {
        end += 1;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
    }
    if end < bytes.len() && matches!(bytes[end], b'e' | b'E') {
        let mut exponent = end + 1;
        if matches!(bytes.get(exponent), Some(b'+' | b'-')) {
            exponent += 1;
        }
        if bytes.get(exponent).is_some_and(u8::is_ascii_digit) {
            end = exponent;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
        }
    }
    text[..end].parse().ok()
}

fn invalid(key: &str, value: impl std::fmt::Debug) -> laravel::Error {
    laravel::Error::msg(format!("Invalid value for preference `{key}`: {value:?}"))
}

fn one_of<'a>(key: &str, value: &'a Value, allowed: &[&str]) -> laravel::Result<&'a str> {
    value
        .as_str()
        .filter(|value| allowed.contains(value))
        .ok_or_else(|| invalid(key, value))
}

/// A preference an extension adds: PHP's `Preference` subclass that `UserPreferences::register`
/// takes. Register its type with [`register`].
pub trait Preference: Send + Sync + 'static {
    /// The key it has in the column and the user's JSON (`getKey`).
    fn key(&self) -> &str;

    /// What it reads as when the column has no value for it, or `null` (`getDefaultValue`).
    fn default_value(&self) -> Value {
        Value::Null
    }

    /// Casts and checks a value that isn't `null` (`cast`, then `assert`); an error refuses the
    /// value, as PHP's `assert()` throws. [`php_bool`], [`php_int`], [`php_float`] and
    /// [`php_string`] are the casts the built-in preferences use.
    ///
    /// # Errors
    ///
    /// Fails when the value isn't valid for the preference.
    fn cast(&self, value: Value) -> laravel::Result<Value> {
        Ok(value)
    }

    /// Whether `PATCH api/me/preferences` may set it (`isCustomizable`).
    fn is_customizable(&self) -> bool {
        true
    }

    /// Whether the column keeps it Crypt-encrypted (`isEncrypted`).
    fn is_encrypted(&self) -> bool {
        false
    }
}

type Registered = Vec<(TypeId, Arc<dyn Preference>)>;

/// The preferences registered on one application, in the order they came. It is a config section
/// only so the synchronous casts can read it: each application loads its own configuration, so
/// each has its own registry, empty until something registers.
#[derive(Clone, Section)]
pub struct PreferenceRegistry {
    preferences: Arc<RwLock<Registered>>,
}

impl std::fmt::Debug for PreferenceRegistry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let preferences = self.preferences.read().unwrap_or_else(PoisonError::into_inner);

        formatter
            .debug_list()
            .entries(preferences.iter().map(|(_, preference)| preference.key()))
            .finish()
    }
}

/// The application's registry. Outside an application there is none.
fn registry() -> Option<Arc<RwLock<Registered>>> {
    laravel::context::Context::current()?;

    Some(Arc::clone(
        &laravel::config().section::<PreferenceRegistry>().preferences,
    ))
}

/// The registered preferences, in the order they came.
fn registered() -> Vec<Arc<dyn Preference>> {
    registry().map_or_else(Vec::new, |registry| {
        registry
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(_, preference)| Arc::clone(preference))
            .collect()
    })
}

fn registered_by_key(key: &str) -> Option<Arc<dyn Preference>> {
    registered().into_iter().find(|preference| preference.key() == key)
}

/// `UserPreferences::register`: adds the preference `P` to this application's preferences.
/// Registering `P` again does nothing.
///
/// # Errors
///
/// Fails outside an application, and when a built-in or another registered preference already has
/// its key.
pub fn register<P: Preference + Default>() -> laravel::Result<()> {
    let registry = registry().ok_or_else(|| laravel::Error::msg("preferences are registered inside an application"))?;
    let built_in = UserPreferences::built_in_keys();
    let mut preferences = registry.write().unwrap_or_else(PoisonError::into_inner);
    if preferences.iter().any(|(id, _)| *id == TypeId::of::<P>()) {
        return Ok(());
    }

    let preference = P::default();
    let key = preference.key();
    if built_in.iter().any(|known| known == key) || preferences.iter().any(|(_, other)| other.key() == key) {
        return Err(laravel::Error::msg(format!("Preference key already in use: {key}")));
    }
    preferences.push((TypeId::of::<P>(), Arc::new(preference)));

    Ok(())
}

/// `UserPreferences::forgetRegisteredPreferences`.
pub fn forget_registered_preferences() {
    if let Some(registry) = registry() {
        registry.write().unwrap_or_else(PoisonError::into_inner).clear();
    }
}

const VIEW_MODES: [&str; 2] = ["grid", "table"];
const SORT_ORDERS: [&str; 2] = ["asc", "desc"];
const PLAYBACK_SPEEDS: [f64; 6] = [0.75, 1.0, 1.25, 1.5, 1.75, 2.0];
const TRANSCODE_QUALITIES: [i64; 6] = [64, 96, 128, 192, 256, 320];

/// Every preference, in the order PHP writes them: by the name of its preference class.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct UserPreferences {
    pub active_extra_panel_tab: Option<String>,
    pub albums_favorites_only: bool,
    pub albums_sort_field: String,
    pub albums_sort_order: String,
    pub albums_view_mode: String,
    pub artists_favorites_only: bool,
    pub artists_sort_field: String,
    pub artists_sort_order: String,
    pub artists_view_mode: String,
    pub confirm_before_closing: bool,
    pub continuous_playback: bool,
    pub crossfade_duration: i64,
    pub current_equalizer_preset: EqualizerPreset,
    pub detect_duplicate_uploads: bool,
    pub equalizer_presets: Vec<EqualizerPreset>,
    pub genres_sort_field: String,
    pub genres_sort_order: String,
    pub home_blocks_order: Vec<String>,
    pub include_public_media: bool,
    pub lastfm_session_key: Option<String>,
    pub listenbrainz_token: Option<String>,
    pub lyrics_zoom_level: i64,
    pub make_uploads_public: bool,
    pub music_playback_speed: f64,
    pub normalize_volume: bool,
    pub podcast_playback_speed: f64,
    pub podcasts_favorites_only: bool,
    pub podcasts_sort_field: String,
    pub podcasts_sort_order: String,
    pub radio_stations_favorites_only: bool,
    pub radio_stations_sort_field: String,
    pub radio_stations_sort_order: String,
    pub radio_stations_view_mode: String,
    pub repeat_mode: String,
    pub show_album_art_overlay: bool,
    pub show_now_playing_notification: bool,
    pub show_waveform: bool,
    pub stream_lossless_when_supported: bool,
    pub support_bar_no_bugging: bool,
    pub theme: String,
    pub transcode_on_mobile: bool,
    pub transcode_quality: i64,
    pub visualizer: String,
    pub volume: f64,
    /// The values of the [registered](register) preferences, by key, in the order they were
    /// registered; written after the built-ins, as PHP merges registered classes after its own.
    #[serde(flatten)]
    pub registered: Map<String, Value>,
}

impl Default for UserPreferences {
    fn default() -> Self {
        Self::from_map(&Map::new()).expect("every default is valid")
    }
}

impl UserPreferences {
    /// The built-in keys PHP keeps encrypted in the column; [`Self::encrypted_keys`] adds the
    /// registered ones.
    pub const ENCRYPTED_KEYS: [&str; 2] = ["lastfm_session_key", "listenbrainz_token"];

    /// The keys a user can't set through the generic preferences endpoint.
    pub const NOT_CUSTOMIZABLE_KEYS: [&str; 3] = ["equalizer_presets", "lastfm_session_key", "listenbrainz_token"];

    /// `UserPreferencesCast::get`: the preferences in a `users.preferences` value.
    pub fn from_column(column: Option<&str>) -> laravel::Result<Self> {
        let mut data = match column.map(serde_json::from_str::<Value>) {
            Some(Ok(Value::Object(data))) => data,
            _ => Map::new(),
        };
        for key in Self::encrypted_keys() {
            if let Some(Value::String(ciphertext)) = data.get(&key) {
                let plain = crypt::decrypt_string(ciphertext).map_or(Value::Null, Value::String);
                data.insert(key, plain);
            }
        }

        Self::from_map(&data)
    }

    /// `UserPreferencesCast::set`: the `users.preferences` value PHP writes for these preferences.
    pub fn to_column(&self) -> laravel::Result<String> {
        let registered = registered();
        let mut data = serde_json::to_value(self)?;
        if let Value::Object(data) = &mut data {
            for key in self.registered.keys() {
                if !registered.iter().any(|preference| preference.key() == key) {
                    data.remove(key);
                }
            }
        }
        for key in Self::encrypted_keys() {
            if let Some(Value::String(plain)) = data.get(&key) {
                let ciphertext = crypt::encrypt_string(plain)?;
                data[&key] = Value::String(ciphertext);
            }
        }

        Ok(crate::helpers::json_encode(&data))
    }

    /// The preferences with `key` set to `value`, cast and checked like a value read from the
    /// column (`UserPreferences::set`).
    pub fn set(&self, key: &str, value: Value) -> laravel::Result<Self> {
        let mut data = match serde_json::to_value(self)? {
            Value::Object(data) => data,
            _ => unreachable!("preferences serialize to an object"),
        };
        if !Self::built_in_keys().iter().any(|known| known == key) && registered_by_key(key).is_none() {
            return Err(laravel::Error::msg(format!("Unknown preference key: {key}")));
        }
        data.insert(key.into(), value);

        Self::from_map(&data)
    }

    /// Whether the generic preferences endpoint may set `key`.
    pub fn customizable(key: &str) -> bool {
        if Self::built_in_keys().iter().any(|known| known == key) {
            return !Self::NOT_CUSTOMIZABLE_KEYS.contains(&key);
        }

        registered_by_key(key).is_some_and(|preference| preference.is_customizable())
    }

    /// The keys kept encrypted in the column: the built-ins', then the registered ones'
    /// (`UserPreferences::encryptedKeys`).
    pub fn encrypted_keys() -> Vec<String> {
        Self::ENCRYPTED_KEYS
            .iter()
            .map(|key| (*key).to_owned())
            .chain(
                registered()
                    .iter()
                    .filter(|preference| preference.is_encrypted())
                    .map(|preference| preference.key().to_owned()),
            )
            .collect()
    }

    /// The keys of the built-in preferences, in PHP's order.
    fn built_in_keys() -> Vec<String> {
        let built_in = Self::from_map_with(&Map::new(), &[]).expect("every default is valid");

        match serde_json::to_value(built_in) {
            Ok(Value::Object(data)) => data.into_iter().map(|(key, _)| key).collect(),
            _ => unreachable!("preferences serialize to an object"),
        }
    }

    fn from_map(data: &Map<String, Value>) -> laravel::Result<Self> {
        Self::from_map_with(data, &registered())
    }

    fn from_map_with(data: &Map<String, Value>, registered: &[Arc<dyn Preference>]) -> laravel::Result<Self> {
        // `null` and a missing key both read as the default...
        let get = |key: &str| data.get(key).filter(|value| !value.is_null());
        let boolean = |key: &str, default: bool| get(key).map_or(default, php_bool);
        let choice = |key: &str, default: &str, allowed: &[&str]| -> laravel::Result<String> {
            get(key).map_or(Ok(default.into()), |value| {
                one_of(key, value, allowed).map(str::to_owned)
            })
        };
        let sort_order = |key: &str| -> laravel::Result<String> {
            let Some(value) = get(key) else {
                return Ok("asc".into());
            };
            let order = php_string(value).to_lowercase();
            SORT_ORDERS
                .contains(&order.as_str())
                .then_some(order)
                .ok_or_else(|| invalid(key, value))
        };
        let view_mode = |key: &str| -> laravel::Result<String> {
            let Some(value) = get(key) else {
                return Ok("grid".into());
            };
            let value = match value.as_str() {
                Some("thumbnails") => json!("grid"),
                Some("list") => json!("table"),
                _ => value.clone(),
            };
            one_of(key, &value, &VIEW_MODES).map(str::to_owned)
        };
        let playback_speed = |key: &str| -> laravel::Result<f64> {
            let speed = get(key).map_or(1.0, php_float);
            PLAYBACK_SPEEDS
                .contains(&speed)
                .then_some(speed)
                .ok_or_else(|| invalid(key, speed))
        };
        let text = |key: &str, default: &str| get(key).map_or(default.into(), php_string);
        let secret = |key: &str| get(key).map(php_string);

        let active_extra_panel_tab = match get("active_extra_panel_tab") {
            None => None,
            Some(value) => Some(
                one_of(
                    "active_extra_panel_tab",
                    value,
                    &["Lyrics", "Artist", "Album", "YouTube"],
                )?
                .to_owned(),
            ),
        };
        let crossfade_duration = get("crossfade_duration").map_or(0, php_int);
        if !(0..=15).contains(&crossfade_duration) {
            return Err(invalid("crossfade_duration", crossfade_duration));
        }
        let current_equalizer_preset = data
            .get("current_equalizer_preset")
            .or_else(|| data.get("equalizer"))
            .and_then(EqualizerPreset::try_from_value)
            .unwrap_or_else(EqualizerPreset::default_preset);
        let equalizer_presets = get("equalizer_presets")
            .and_then(Value::as_array)
            .map(|presets| {
                presets
                    .iter()
                    .filter_map(EqualizerPreset::try_from_value)
                    .filter(|preset| preset.id.is_some() && preset.name.as_deref().is_some_and(|name| !name.is_empty()))
                    .collect()
            })
            .unwrap_or_default();
        let home_blocks_order = get("home_blocks_order")
            .and_then(Value::as_array)
            .map(|blocks| blocks.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        let transcode_quality = match get("transcode_quality") {
            None => i64::from(laravel::config().section::<Streaming>().bitrate),
            Some(value) => Some(php_int(value))
                .filter(|quality| TRANSCODE_QUALITIES.contains(quality))
                .unwrap_or(128),
        };
        let registered = registered
            .iter()
            .map(|preference| {
                let key = preference.key();
                let value = match get(key) {
                    None => preference.default_value(),
                    Some(value) => preference.cast(value.clone())?,
                };

                Ok((key.to_owned(), value))
            })
            .collect::<laravel::Result<Map<String, Value>>>()?;

        Ok(Self {
            active_extra_panel_tab,
            albums_favorites_only: boolean("albums_favorites_only", false),
            albums_sort_field: choice(
                "albums_sort_field",
                "name",
                &[
                    "name",
                    "artist_name",
                    "year",
                    "created_at",
                    "length",
                    "rating",
                    "favorite",
                ],
            )?,
            albums_sort_order: sort_order("albums_sort_order")?,
            albums_view_mode: view_mode("albums_view_mode")?,
            artists_favorites_only: boolean("artists_favorites_only", false),
            artists_sort_field: choice(
                "artists_sort_field",
                "name",
                &["name", "created_at", "rating", "favorite"],
            )?,
            artists_sort_order: sort_order("artists_sort_order")?,
            artists_view_mode: view_mode("artists_view_mode")?,
            confirm_before_closing: boolean("confirm_before_closing", false),
            continuous_playback: boolean("continuous_playback", false),
            crossfade_duration,
            current_equalizer_preset,
            detect_duplicate_uploads: boolean("detect_duplicate_uploads", true),
            equalizer_presets,
            genres_sort_field: choice("genres_sort_field", "name", &["name", "song_count"])?,
            genres_sort_order: sort_order("genres_sort_order")?,
            home_blocks_order,
            include_public_media: boolean("include_public_media", true),
            lastfm_session_key: secret("lastfm_session_key"),
            listenbrainz_token: secret("listenbrainz_token"),
            lyrics_zoom_level: get("lyrics_zoom_level").map_or(1, php_int),
            make_uploads_public: boolean("make_uploads_public", false),
            music_playback_speed: playback_speed("music_playback_speed")?,
            normalize_volume: boolean("normalize_volume", true),
            podcast_playback_speed: playback_speed("podcast_playback_speed")?,
            podcasts_favorites_only: boolean("podcasts_favorites_only", false),
            podcasts_sort_field: choice(
                "podcasts_sort_field",
                "title",
                &["title", "last_played_at", "subscribed_at", "author"],
            )?,
            podcasts_sort_order: sort_order("podcasts_sort_order")?,
            radio_stations_favorites_only: boolean("radio_stations_favorites_only", false),
            radio_stations_sort_field: choice(
                "radio_stations_sort_field",
                "name",
                &["name", "created_at", "favorite"],
            )?,
            radio_stations_sort_order: sort_order("radio_stations_sort_order")?,
            radio_stations_view_mode: view_mode("radio_stations_view_mode")?,
            repeat_mode: choice("repeat_mode", "NO_REPEAT", &["NO_REPEAT", "REPEAT_ALL", "REPEAT_ONE"])?,
            show_album_art_overlay: boolean("show_album_art_overlay", true),
            show_now_playing_notification: boolean("show_now_playing_notification", true),
            show_waveform: boolean("show_waveform", true),
            stream_lossless_when_supported: boolean("stream_lossless_when_supported", true),
            support_bar_no_bugging: boolean("support_bar_no_bugging", false),
            theme: text("theme", "classic"),
            transcode_on_mobile: boolean("transcode_on_mobile", true),
            transcode_quality,
            visualizer: text("visualizer", "default"),
            volume: get("volume").map_or(7.0, php_float),
            registered,
        })
    }
}
