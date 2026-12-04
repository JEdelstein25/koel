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
    /// A non-empty array to PHP whose keys aren't `0` to `n - 1`: a JSON object in a POST's body,
    /// or bracketed keys in a query string (`id[a]=b`). Its values are read the same way, in the
    /// order they came.
    Object(Vec<(String, Input)>),
    /// A key that is present with an empty value.
    Null,
    /// A JSON number in a POST's body.
    Number(serde_json::Number),
    /// A JSON boolean in a POST's body.
    Bool(bool),
    /// A JSON body's flat list of scalars, each keeping its type: PHP's `json_decode($body, true)`
    /// makes it, and no rule accepts an item of the wrong type.
    Items(Vec<Input>),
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
        let mut inputs = plain(query.as_bytes());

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
                plain(body)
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
                Some(Input::List(_) | Input::Items(_) | Input::Object(_) | Input::Other) => "[]".to_owned(),
                Some(Input::Number(number)) => number.to_string(),
                Some(Input::Bool(true)) => "1".to_owned(),
                _ => String::new(),
            }),
            _ => Format::Xml,
        }
    }
}

/// The plain input view of a query string or form body: PHP's `parse_str` tree (`php_parse_str`),
/// read through koel's `TrimStrings` and `ConvertEmptyStringsToNull`.
fn plain(input: &[u8]) -> HashMap<String, Input> {
    crate::http::php_parse_str(input)
        .into_iter()
        .map(|(key, value)| (key, input_of(value)))
        .collect()
}

/// One value of the `parse_str` tree as an input. Its leaves are strings, which are trimmed and
/// turn empty ones into null; an array holding anything else (a nested one) is `Other` to PHP.
fn input_of(value: Value) -> Input {
    match value {
        Value::Null => Input::Null,
        Value::String(value) => text(&value).map_or(Input::Null, Input::Text),
        Value::Array(items) if items.iter().all(Value::is_string) => Input::List(
            items
                .into_iter()
                .map(|item| text(item.as_str().unwrap_or_default()))
                .collect(),
        ),
        Value::Object(fields) => Input::Object(fields.into_iter().map(|(key, value)| (key, input_of(value))).collect()),
        // `php_parse_str` builds strings and nested arrays only.
        _ => Input::Other,
    }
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
        Value::Object(object) => Input::Object(
            object
                .into_iter()
                .map(|(key, value)| (key, json_input(value)))
                .collect(),
        ),
        Value::Array(items) if items.is_empty() => Input::List(Vec::new()),
        // A flat list of scalars keeps every item's type, as PHP's body carries it. A list with an
        // object or a nested array is a shape `NormalizeSubsonicArrayParams` never makes and no
        // rule reads.
        Value::Array(items)
            if items
                .iter()
                .all(|item| item.is_string() || item.is_number() || item.is_boolean() || item.is_null()) =>
        {
            Input::Items(items.into_iter().map(json_input).collect())
        }
        // Any other array or object keeps its children as PHP's array has them.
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
        assert_eq!(
            request.input("nested"),
            Some(&Input::Object(
                [("x".to_owned(), Input::Text("1".to_owned()))].into_iter().collect()
            ))
        );
    }

    #[test]
    fn bracketed_keys_nest_like_php_parse_str() {
        let request = get("id[a]=b&id[x][y]=c&id[]=first&id[]=second&id[a]=again&id[2]=third");

        assert_eq!(
            request.input("id"),
            Some(&Input::Object(
                [
                    ("a".to_owned(), Input::Text("again".to_owned())),
                    (
                        "x".to_owned(),
                        Input::Object([("y".to_owned(), Input::Text("c".to_owned()))].into_iter().collect())
                    ),
                    ("0".to_owned(), Input::Text("first".to_owned())),
                    ("1".to_owned(), Input::Text("second".to_owned())),
                    ("2".to_owned(), Input::Text("third".to_owned())),
                ]
                .into_iter()
                .collect()
            ))
        );

        // `parse_str("id[a=b")` splits the pair at `=` first, then turns the unclosed `[` into
        // `_`: PHP answers `["id_a" => "b"]`, checked with `php -r`.
        let unclosed = get("id[a=b");
        assert_eq!(unclosed.string("id_a"), Some("b"));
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

    #[test]
    fn a_json_body_keeps_the_types_of_a_flat_list() {
        let request = SubsonicRequest::parse(
            true,
            Some("application/json"),
            "",
            br#"{"songId": ["u", 1, true, null, ""], "nested": [[1]], "object": {"a": 1}}"#,
        );

        assert_eq!(
            request.input("songId"),
            Some(&Input::Items(vec![
                Input::Text("u".into()),
                Input::Number(1.into()),
                Input::Bool(true),
                Input::Null,
                Input::Null,
            ]))
        );
        // A list holding a nested array is `Input::Other`, as any non-empty array is to PHP; an
        // object is PHP's associative array (`Input::Object`), whose values are its items.
        assert_eq!(request.input("nested"), Some(&Input::Other));
        assert_eq!(
            request.input("object"),
            Some(&Input::Object(
                [("a".to_owned(), Input::Number(1.into()))].into_iter().collect()
            ))
        );
    }
}
