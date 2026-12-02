//! A podcast episode's metadata, stored as JSON in `songs.episode_metadata`: poddle's
//! `EpisodeMetadata` read through koel's `EpisodeMetadataCast`.

use std::borrow::Cow;

use laravel::db::{AnyRow, Decode, Nullable, Value};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::helpers::{php, php_date};

/// The cast reads a value it can't make sense of, including SQL NULL, as metadata whose fields are
/// all empty, and writes JSON with the keys of poddle's `toArray`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpisodeMetadata {
    pub link: Option<String>,
    /// RFC 2822, such as `Mon, 01 Jan 2024 10:00:00 +0000`.
    pub pub_date: Option<String>,
    pub description: Option<String>,
    /// In seconds.
    pub duration: Option<i64>,
    pub image: Option<String>,
    pub explicit: Option<bool>,
    pub transcripts: Vec<Transcript>,
    pub episode: Option<i64>,
    pub season: Option<i64>,
    #[serde(rename = "type")]
    pub kind: Option<EpisodeType>,
    pub block: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transcript {
    pub url: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub language: Option<String>,
    pub rel: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EpisodeType {
    Full,
    Trailer,
    Bonus,
}

impl EpisodeMetadata {
    /// What `EpisodeMetadataCast::get` returns for a stored value.
    pub fn from_json_text(value: Option<&str>) -> Self {
        value
            .and_then(|value| serde_json::from_str::<Json>(value).ok())
            .and_then(|data| Self::from_array(&data))
            .unwrap_or_default()
    }

    /// poddle's `EpisodeMetadata::fromArray`, with PHP's coercions of loosely typed values.
    /// `None` is where PHP throws, which the cast turns into empty metadata.
    fn from_array(data: &Json) -> Option<Self> {
        if !matches!(data, Json::Array(_) | Json::Object(_)) {
            return None;
        }
        let get = |key| php::get(data, key).filter(|value| !value.is_null());

        Some(Self {
            link: optional(get("link"), nullable_string)?,
            pub_date: optional(get("pub_date"), |value| parse_date(&nullable_string(value)?))?.flatten(),
            description: optional(get("description"), nullable_string)?,
            duration: parse_duration(get("duration"))?,
            image: optional(get("image"), nullable_string)?,
            explicit: optional(get("explicit"), nullable_bool)?,
            transcripts: transcripts(php::get(data, "transcripts"))?,
            episode: get("episode").map(php::int),
            season: get("season").map(php::int),
            kind: match get("type") {
                None => None,
                Some(value) => match nullable_string(value)?.as_str() {
                    "full" => Some(EpisodeType::Full),
                    "trailer" => Some(EpisodeType::Trailer),
                    "bonus" => Some(EpisodeType::Bonus),
                    _ => None,
                },
            },
            block: get("block").map(validate_boolean),
        })
    }

    /// poddle's `toJson`, which is PHP's `json_encode` of `toArray`.
    fn to_json(&self) -> String {
        crate::helpers::json_encode(&serde_json::to_value(self).expect("episode metadata serializes"))
    }
}

/// A missing value is `Some(None)`; one `read` rejects is `None`, where PHP throws.
fn optional<T>(value: Option<&Json>, read: impl Fn(&Json) -> Option<T>) -> Option<Option<T>> {
    match value {
        None => Some(None),
        Some(value) => read(value).map(Some),
    }
}

/// A scalar passed to a `?string` parameter; an array is a `TypeError`.
fn nullable_string(value: &Json) -> Option<String> {
    match value {
        Json::Number(number) => Some(php_number(number)),
        other => php::string(other),
    }
}

/// PHP prints a whole float without a fraction: `1.0` is `"1"`.
fn php_number(number: &serde_json::Number) -> String {
    match number.as_f64() {
        Some(float) if number.is_f64() && float.fract() == 0.0 && float.abs() < 1e15 => format!("{float:.0}"),
        _ => number.to_string(),
    }
}

/// A scalar passed to a `?bool` parameter; an array is a `TypeError`.
fn nullable_bool(value: &Json) -> Option<bool> {
    match value {
        Json::Array(_) | Json::Object(_) => None,
        other => Some(php::truthy_value(other)),
    }
}

/// `filter_var($value, FILTER_VALIDATE_BOOLEAN)`.
fn validate_boolean(value: &Json) -> bool {
    match value {
        Json::Bool(value) => *value,
        Json::Array(_) | Json::Object(_) | Json::Null => false,
        other => nullable_string(other)
            .is_some_and(|value| matches!(php::trim(&value).to_lowercase().as_str(), "1" | "true" | "on" | "yes")),
    }
}

/// `parseDuration(string|int|null)`: `h:m:s`, `m:s` or seconds; `None` where PHP throws.
fn parse_duration(value: Option<&Json>) -> Option<Option<i64>> {
    let Some(value) = value else {
        return Some(None);
    };
    let text = match value {
        Json::Bool(value) => i64::from(*value).to_string(),
        Json::Number(number) => php_number(number),
        Json::String(value) => value.clone(),
        _ => return None,
    };

    parse_duration_text(&text)
}

/// `parseDuration` of a string: `""` and `"0"` are no duration; `None` is where PHP throws.
pub(crate) fn parse_duration_text(text: &str) -> Option<Option<i64>> {
    if !php::truthy(text) {
        return Some(None);
    }

    // sscanf("%d:%d:%d"): each %d skips whitespace and reads a signed integer.
    let mut parts = Vec::new();
    let mut rest = text;
    while parts.len() < 3 {
        let Some(number) = php::leading_int(rest) else { break };
        parts.push(number);
        let trimmed = rest.trim_start();
        let sign = usize::from(trimmed.starts_with(['+', '-']));
        let digits = trimmed[sign..]
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(trimmed.len() - sign);
        rest = &trimmed[sign + digits..];
        match rest.strip_prefix(':') {
            Some(after) if parts.len() < 3 => rest = after,
            _ => break,
        }
    }

    match parts[..] {
        [seconds] => Some(Some(seconds)),
        [minutes, seconds] => Some(Some(minutes.saturating_mul(60).saturating_add(seconds))),
        [hours, minutes, seconds] => Some(Some(
            hours
                .saturating_mul(3600)
                .saturating_add(minutes.saturating_mul(60))
                .saturating_add(seconds),
        )),
        _ => None,
    }
}

fn transcripts(value: Option<&Json>) -> Option<Vec<Transcript>> {
    let Some(value) = value else {
        return Some(Vec::new());
    };
    if !matches!(value, Json::Array(_) | Json::Object(_)) {
        return None;
    }

    php::values(value)
        .map(|item| {
            if !matches!(item, Json::Array(_) | Json::Object(_)) {
                return None;
            }
            let field = |key| php::get(item, key).filter(|value| !value.is_null());

            Some(Transcript {
                url: nullable_string(field("url")?)?,
                kind: nullable_string(field("type")?)?,
                language: optional(field("language"), nullable_string)?,
                rel: optional(field("rel"), nullable_string)?,
            })
        })
        .collect()
}

/// poddle's `parseDateTime`: `DateTime::createFromFormat(DATE_RFC2822, ...)` formatted back with
/// `DATE_RFC2822`. `""` and `"0"` are no date; `None` is where PHP throws.
pub(crate) fn parse_date(input: &str) -> Option<Option<String>> {
    if !php::truthy(input) {
        return Some(None);
    }

    php_date::create_from_rfc2822(input).map(|date| Some(date.to_rfc2822()))
}

impl Decode for EpisodeMetadata {
    const NULLABLE: bool = true;

    fn decode(row: &AnyRow, index: usize) -> laravel::Result<Self> {
        Ok(Self::from_json_text(Option::<String>::decode(row, index)?.as_deref()))
    }
}

impl Nullable for EpisodeMetadata {
    fn null() -> Value<'static> {
        Value::Text(None)
    }
}

impl From<EpisodeMetadata> for Value<'_> {
    fn from(metadata: EpisodeMetadata) -> Self {
        (&metadata).into()
    }
}

impl From<&EpisodeMetadata> for Value<'_> {
    fn from(metadata: &EpisodeMetadata) -> Self {
        Value::Text(Some(Cow::Owned(metadata.to_json())))
    }
}

impl From<&&EpisodeMetadata> for Value<'_> {
    fn from(metadata: &&EpisodeMetadata) -> Self {
        (*metadata).into()
    }
}
