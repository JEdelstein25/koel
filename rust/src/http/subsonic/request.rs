//! The parameters of a Subsonic request as PHP's controllers read them with `$request->input()`.
//!
//! PHP reads the query string, and a POST's form or JSON body over it (the body wins a key both
//! name), with `parse_str`'s rules: the last of repeated keys wins, `.` and space in a key become
//! `_`, and `key[]` builds a list. koel's `TrimStrings` and `ConvertEmptyStringsToNull` then trim
//! each text and turn an empty one into null. Subsonic clients repeat keys for lists (`id=1&id=2`),
//! so `NormalizeSubsonicArrayParams` reads the raw query string and POST body again and makes each
//! key that appears more than once a list of its raw values; keys ending in `[]` are left alone.

use std::collections::HashMap;

use serde_json::Value;

/// One input value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    Text(String),
    /// A list, from repeated keys or `key[]`; `None` for an item that was empty.
    List(Vec<Option<String>>),
    /// A key that is present with an empty value.
    Null,
    /// A JSON number in a POST's body.
    Number(serde_json::Number),
    /// A JSON boolean in a POST's body.
    Bool(bool),
    /// Anything a controller can't read as text or a list of texts, such as a nested array: a
    /// non-empty array to PHP.
    Other,
}

/// The format the client asked for with `f`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Format {
    Xml,
    Json,
    /// JSONP with the `callback` parameter as given (validated when the response renders).
    Jsonp(String),
}

#[derive(Debug, Clone, Default)]
pub struct SubsonicRequest {
    inputs: HashMap<String, Input>,
}

impl SubsonicRequest {
    /// The parameters of a request with this query string and, for a POST, this body. A JSON body
    /// is read when `content_type` names JSON, as Laravel's `isJson()` does.
    pub fn parse(is_post: bool, content_type: Option<&str>, query: &str, body: &[u8]) -> Self {
        let mut inputs = trimmed(parse_str(query.as_bytes()));

        if is_post {
            let is_json = content_type.is_some_and(|value| value.contains("/json") || value.contains("+json"));
            let body_inputs = if is_json {
                serde_json::from_slice::<Value>(body)
                    .ok()
                    .and_then(|value| value.as_object().cloned())
                    .map(|object| {
                        object
                            .into_iter()
                            .map(|(key, value)| (key, json_input(value)))
                            .collect()
                    })
                    .unwrap_or_default()
            } else if content_type.is_some_and(|value| value.starts_with("application/x-www-form-urlencoded")) {
                trimmed(parse_str(body))
            } else {
                HashMap::new()
            };
            inputs.extend(body_inputs);
        }

        // NormalizeSubsonicArrayParams...
        let mut raw = raw_values(query.as_bytes());
        if is_post {
            for (key, values) in raw_values(body) {
                raw.entry(key).or_default().extend(values);
            }
        }
        for (key, values) in raw {
            if values.len() > 1 {
                inputs.insert(key, Input::List(values.into_iter().map(Some).collect()));
            }
        }

        Self { inputs }
    }

    pub fn input(&self, name: &str) -> Option<&Input> {
        self.inputs.get(name)
    }

    /// The parameter when it's a non-empty text, as `AuthenticateSubsonicRequests::stringInput`
    /// reads it: `None` when it's missing, empty or a list.
    pub fn string(&self, name: &str) -> Option<&str> {
        match self.inputs.get(name) {
            Some(Input::Text(text)) => Some(text),
            _ => None,
        }
    }

    /// The format, from `$request->input('f')`: anything but `json` or `jsonp` is XML.
    pub fn format(&self) -> Format {
        match self.string("f") {
            Some("json") => Format::Json,
            Some("jsonp") => Format::Jsonp(match self.inputs.get("callback") {
                Some(Input::Text(callback)) => callback.clone(),
                // `(string) $request->input('callback', '')`; a list never passes as a callback...
                Some(Input::List(_) | Input::Other) => "[]".to_owned(),
                Some(Input::Number(number)) => number.to_string(),
                Some(Input::Bool(true)) => "1".to_owned(),
                _ => String::new(),
            }),
            _ => Format::Xml,
        }
    }
}

/// `parse_str` for the keys a Subsonic request uses: a plain key's last value wins, `key[]`
/// appends to a list, and any other bracketed key is a nested array.
fn parse_str(input: &[u8]) -> Vec<(String, RawInput)> {
    let mut inputs: Vec<(String, RawInput)> = Vec::new();

    for (key, value) in url::form_urlencoded::parse(input) {
        let (name, rest) = key
            .split_once('[')
            .map_or((key.as_ref(), None), |(name, rest)| (name, Some(rest)));
        let name = name.trim_start_matches(' ').replace(['.', ' '], "_");
        if name.is_empty() {
            continue;
        }
        let value = value.into_owned();
        let position = inputs.iter().position(|(existing, _)| *existing == name);
        let new = match (rest, position.map(|index| &mut inputs[index].1)) {
            (None, _) => RawInput::Text(value),
            (Some("]"), Some(RawInput::List(items))) => {
                items.push(value);
                continue;
            }
            (Some("]"), _) => RawInput::List(vec![value]),
            (Some(_), _) => RawInput::Nested,
        };
        match position {
            Some(index) => inputs[index].1 = new,
            None => inputs.push((name, new)),
        }
    }

    inputs
}

enum RawInput {
    Text(String),
    List(Vec<String>),
    Nested,
}

/// `TrimStrings` and `ConvertEmptyStringsToNull`.
fn trimmed(inputs: Vec<(String, RawInput)>) -> HashMap<String, Input> {
    inputs
        .into_iter()
        .map(|(key, value)| {
            let input = match value {
                RawInput::Text(value) => text(&value).map_or(Input::Null, Input::Text),
                RawInput::List(items) => Input::List(items.iter().map(|item| text(item)).collect()),
                RawInput::Nested => Input::Other,
            };
            (key, input)
        })
        .collect()
}

/// A trimmed text, or `None` when it's empty.
fn text(value: &str) -> Option<String> {
    Some(crate::http::trim_input(value).to_owned()).filter(|value| !value.is_empty())
}

fn json_input(value: Value) -> Input {
    match value {
        Value::Null => Input::Null,
        Value::String(value) => text(&value).map_or(Input::Null, Input::Text),
        Value::Number(number) => Input::Number(number),
        Value::Bool(value) => Input::Bool(value),
        // `json_decode($body, true)` makes `{}` the same empty array as `[]`...
        Value::Object(object) if object.is_empty() => Input::List(Vec::new()),
        Value::Array(items) if items.iter().all(|item| item.is_string() || item.is_null()) => {
            Input::List(items.iter().map(|item| item.as_str().and_then(text)).collect())
        }
        _ => Input::Other,
    }
}

/// `QueryStringParser::parse`: each `key=value` pair, `urldecode`d, by key, skipping pairs
/// without `=` and keys ending in `[]`.
fn raw_values(input: &[u8]) -> HashMap<String, Vec<String>> {
    let mut values: HashMap<String, Vec<String>> = HashMap::new();

    for pair in input.split(|byte| *byte == b'&') {
        let Some(equals) = pair.iter().position(|byte| *byte == b'=') else {
            continue;
        };
        let key = urldecode(&pair[..equals]);
        if key.ends_with("[]") {
            continue;
        }
        values.entry(key).or_default().push(urldecode(&pair[equals + 1..]));
    }

    values
}

/// PHP's `urldecode`: `+` is a space and `%XX` a byte.
fn urldecode(input: &[u8]) -> String {
    let spaced: Vec<u8> = input
        .iter()
        .map(|byte| if *byte == b'+' { b' ' } else { *byte })
        .collect();

    percent_encoding::percent_decode(&spaced)
        .decode_utf8_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(query: &str) -> SubsonicRequest {
        SubsonicRequest::parse(false, None, query, b"")
    }

    #[test]
    fn repeated_keys_become_lists_of_their_raw_values() {
        let request = get("id=1&id=+2+&name=a&name=b&single=x&tag[]=a&tag[]=b");

        assert_eq!(
            request.input("id"),
            Some(&Input::List(vec![Some("1".into()), Some(" 2 ".into())]))
        );
        assert_eq!(request.string("single"), Some("x"));
        assert_eq!(request.string("id"), None);
        assert_eq!(
            request.input("tag"),
            Some(&Input::List(vec![Some("a".into()), Some("b".into())]))
        );
    }

    #[test]
    fn single_values_are_trimmed_and_empty_ones_are_null() {
        let request = get("apiKey=%20key%20&u=&p=+&a.b=1&nested[x]=1");

        assert_eq!(request.string("apiKey"), Some("key"));
        assert_eq!(request.input("u"), Some(&Input::Null));
        assert_eq!(request.input("p"), Some(&Input::Null));
        assert_eq!(request.string("a_b"), Some("1"));
        assert_eq!(request.input("nested"), Some(&Input::Other));
    }

    #[test]
    fn a_post_body_is_input_and_wins_over_the_query() {
        let form = Some("application/x-www-form-urlencoded");
        let request = SubsonicRequest::parse(true, form, "c=query&id=1&a.b=1", b"id=2&f=json&a_b=2");

        assert_eq!(request.format(), Format::Json);
        assert_eq!(request.string("c"), Some("query"));
        assert_eq!(request.string("a_b"), Some("2"), "the body wins");
        assert_eq!(
            request.input("id"),
            Some(&Input::List(vec![Some("1".into()), Some("2".into())]))
        );

        // A GET's body isn't input...
        assert_eq!(
            SubsonicRequest::parse(false, form, "f=xml", b"f=json").format(),
            Format::Xml
        );

        let json = SubsonicRequest::parse(true, Some("application/json"), "", br#"{"f":"jsonp","callback":"cb"}"#);
        assert_eq!(json.format(), Format::Jsonp("cb".into()));
    }
}
