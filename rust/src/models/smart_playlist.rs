//! The rules of a smart playlist: app/Values/SmartPlaylist and the SmartPlaylist* enums.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::helpers::{TestableIdentifier, Uuid, php};

/// A group of rules. A song matches a smart playlist when it matches every rule of any one group.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RawRuleGroup")]
pub struct SmartPlaylistRuleGroup {
    pub id: String,
    pub rules: Vec<SmartPlaylistRule>,
}

impl SmartPlaylistRuleGroup {
    /// `SmartPlaylistRuleGroupCollection::create(Arr::wrap($payload))`, as
    /// `ValidSmartPlaylistRulePayload` runs it on a request's rules: null is no groups, another
    /// scalar a list of one invalid group, and an object a list of its values.
    pub fn many_from_payload(payload: &Value) -> Result<Vec<Self>, String> {
        php_list(payload)
            .into_iter()
            .map(|group| serde_json::from_value(object(group)?.clone()).map_err(|error| error.to_string()))
            .collect()
    }
}

/// `Arr::wrap` then `collect`: the items of a list or object, nothing for null, else the value.
fn php_list(value: &Value) -> Vec<&Value> {
    match value {
        Value::Null => Vec::new(),
        Value::Array(items) => items.iter().collect(),
        Value::Object(items) => items.values().collect(),
        other => vec![other],
    }
}

/// A group or rule is a PHP array with string keys; serde would also read a struct from a list.
fn object(value: &Value) -> Result<&Value, String> {
    if value.is_object() {
        Ok(value)
    } else {
        Err(format!("{value} is not an object"))
    }
}

#[derive(Deserialize)]
struct RawRuleGroup {
    id: String,
    /// `collect(Arr::get($array, 'rules', []))`, so a missing or null list is empty.
    #[serde(default)]
    rules: Value,
}

impl TryFrom<RawRuleGroup> for SmartPlaylistRuleGroup {
    type Error = String;

    fn try_from(raw: RawRuleGroup) -> Result<Self, String> {
        if !is_uuid(&raw.id) {
            return Err(format!("`{}` is not a UUID", raw.id));
        }
        let rules = php_list(&raw.rules)
            .into_iter()
            .map(|rule| serde_json::from_value(object(rule)?.clone()).map_err(|error| error.to_string()))
            .collect::<Result<_, String>>()?;

        Ok(Self { id: raw.id, rules })
    }
}

/// One condition, such as "title contains love". `value` holds one value, or two for the
/// "between" operators, as the strings and numbers the client sent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RawRule")]
pub struct SmartPlaylistRule {
    pub id: String,
    pub model: SmartPlaylistModel,
    pub operator: SmartPlaylistOperator,
    pub value: Vec<Value>,
}

#[derive(Deserialize)]
struct RawRule {
    id: Option<Value>,
    model: SmartPlaylistModel,
    operator: SmartPlaylistOperator,
    value: Vec<Value>,
}

/// `SmartPlaylistRule::assertConfig`: PHP drops every rule of a playlist when one fails it.
impl TryFrom<RawRule> for SmartPlaylistRule {
    type Error = String;

    fn try_from(raw: RawRule) -> Result<Self, String> {
        // PHP checks a truthy id, and generates one only when it's missing or null.
        let id = match raw.id {
            None | Some(Value::Null) => Uuid::generate(),
            Some(Value::String(id)) if is_uuid(&id) => id,
            Some(id) if php::truthy_value(&id) => return Err(format!("{id} is not a UUID")),
            Some(id) => php::string(&id).unwrap_or_default(),
        };
        let count = if raw.operator.takes_two_values() { 2 } else { 1 };
        if raw.value.len() != count {
            return Err(format!("`{:?}` takes {count} values", raw.operator));
        }
        if let Some(value) = raw
            .value
            .iter()
            .find(|value| !valid_value(raw.model, raw.operator, value))
        {
            return Err(format!("{value} is not a value for `{:?}`", raw.model));
        }

        Ok(Self {
            id,
            model: raw.model,
            operator: raw.operator,
            value: raw.value,
        })
    }
}

fn valid_value(model: SmartPlaylistModel, operator: SmartPlaylistOperator, value: &Value) -> bool {
    if operator.takes_day_count() {
        is_integerish(value)
    } else if model.is_date() {
        value
            .as_str()
            .is_some_and(|date| laravel::time::civil::Date::strptime("%Y-%m-%d", date).is_ok())
    } else if model.is_numeric() {
        is_numeric(value)
    } else {
        value.is_string()
    }
}

/// Webmozart's `Assert::integerish`: a number, or a numeric string, without a fractional part.
fn is_integerish(value: &Value) -> bool {
    is_numeric(value) && numeric(value).is_some_and(|number| number.fract() == 0.0)
}

/// PHP's `is_numeric` for the JSON values a rule can hold.
fn is_numeric(value: &Value) -> bool {
    numeric(value).is_some()
}

fn numeric(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => {
            let text = text.trim_start_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
            let text = text.trim_end_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
            // Rust also parses "inf" and "nan", which PHP doesn't take for numbers.
            let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
            let well_formed = unsigned.starts_with(|c: char| c.is_ascii_digit() || c == '.');

            well_formed.then(|| text.parse::<f64>().ok()).flatten()
        }
        _ => None,
    }
}

/// Webmozart's `Assert::uuid`: any version, in either case, with an optional `urn:uuid:` prefix.
fn is_uuid(value: &str) -> bool {
    let value = value.strip_prefix("urn:").unwrap_or(value);
    let value = value.strip_prefix("uuid:").unwrap_or(value);
    let value = value.trim_start_matches('{').trim_end_matches('}');

    value.len() == 36
        && value.char_indices().all(|(index, character)| match index {
            8 | 13 | 18 | 23 => character == '-',
            _ => character.is_ascii_hexdigit(),
        })
}

/// What a rule compares: a song column, or a column of the user's interactions with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SmartPlaylistModel {
    #[serde(rename = "album.name")]
    AlbumName,
    #[serde(rename = "artist.name")]
    ArtistName,
    #[serde(rename = "created_at")]
    DateAdded,
    #[serde(rename = "updated_at")]
    DateModified,
    #[serde(rename = "genre")]
    Genre,
    #[serde(rename = "interactions.last_played_at")]
    LastPlayed,
    #[serde(rename = "length")]
    Length,
    #[serde(rename = "interactions.play_count")]
    PlayCount,
    #[serde(rename = "title")]
    Title,
    #[serde(rename = "interactions.user_id")]
    UserId,
    #[serde(rename = "year")]
    Year,
}

impl SmartPlaylistModel {
    pub const fn is_text(self) -> bool {
        matches!(self, Self::AlbumName | Self::ArtistName | Self::Genre | Self::Title)
    }

    pub const fn is_numeric(self) -> bool {
        matches!(self, Self::Length | Self::PlayCount | Self::Year)
    }

    pub const fn is_date(self) -> bool {
        matches!(self, Self::LastPlayed | Self::DateAdded | Self::DateModified)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SmartPlaylistOperator {
    Is,
    IsNot,
    Contains,
    NotContain,
    IsBetween,
    IsGreaterThan,
    IsLessThan,
    BeginsWith,
    EndsWith,
    InLast,
    NotInLast,
    IsNotBetween,
}

impl SmartPlaylistOperator {
    pub const fn takes_two_values(self) -> bool {
        matches!(self, Self::IsBetween | Self::IsNotBetween)
    }

    pub const fn takes_day_count(self) -> bool {
        matches!(self, Self::InLast | Self::NotInLast)
    }

    pub const fn is_negative(self) -> bool {
        matches!(self, Self::IsNot | Self::NotContain | Self::IsNotBetween)
    }
}
