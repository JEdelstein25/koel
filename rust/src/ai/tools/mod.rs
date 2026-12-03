//! The assistant's tools (app/Ai/Tools), the ones of issue #143's scope: listing the library,
//! playback, information and statistics, lyrics, and album, artist and lyrics editing. The
//! favorites, playlist and radio and podcast tools of the same directory are issue #144's.
//!
//! Every tool holds the request's [`AiRequestContext`] and the shared [`AiAssistantResult`]; the
//! repositories and services it uses are free functions and the shared [`PlaybackService`]. A
//! tool's `name` is the PHP class's basename, its `description` and `schema` PHP's strings and
//! JSON schema, and its `handle` answers what PHP's does for the same arguments, odd ones
//! included: the request is read the way laravel/ai's `Tools\Request` is (`isset` is a present,
//! non-null key; `??` treats a null like a missing key), and a value PHP's weak typing refuses
//! fails the tool the way PHP's `TypeError` fails the prompt.

pub mod editing;
pub mod info;
pub mod library;
pub mod lyrics;
pub mod playback;
use std::sync::Arc;

use serde_json::Value;

use crate::helpers::php;

use super::result::AiAssistantResult;
use super::services::PlaybackService;

/// A tool that holds the request's [`AiRequestContext`] and the shared [`Parts`]: the struct with
/// its `new`, as every tool in PHP's `App\Ai\Tools` is constructed.
macro_rules! tool {
    ($name:ident) => {
        #[doc = concat!("`", stringify!($name), "`.")]
        pub struct $name {
            context: ::std::sync::Arc<crate::ai::context::AiRequestContext>,
            /// The shared parts, which this tool may leave unused: every tool is built the same
            /// way, with the result and the playback service at hand.
            #[allow(dead_code)]
            parts: crate::ai::tools::Parts,
        }

        impl $name {
            pub fn new(
                context: ::std::sync::Arc<crate::ai::context::AiRequestContext>,
                parts: crate::ai::tools::Parts,
            ) -> Self {
                Self { context, parts }
            }
        }
    };
}

pub(crate) use tool;

/// The pieces every tool shares: the result to set and the playback service to queue with.
pub struct Parts {
    pub result: Arc<AiAssistantResult>,
    pub playback: PlaybackService,
}

impl Parts {
    pub fn new(result: Arc<AiAssistantResult>) -> Self {
        Self {
            playback: PlaybackService::new(Arc::clone(&result)),
            result,
        }
    }
}

/// The `Request` helpers, named after the PHP operations they stand for.
pub(crate) mod request {
    use super::{Value, php};

    /// `isset($request[$key])`: the key is present and not null. `array_key_exists` (the key
    /// present, null included) is `arguments.get(key)`.
    pub fn isset<'a>(arguments: &'a Value, key: &str) -> Option<&'a Value> {
        arguments.get(key).filter(|value| !value.is_null())
    }

    /// A value as PHP passes it to a `string` parameter under weak typing: a string as it is, a
    /// number or boolean as `(string)` makes it, and null as the empty string PHP's deprecated
    /// coercion gives. What PHP's `TypeError` refuses (an array or object) is `Err`.
    pub fn string(value: &Value) -> laravel::Result<String> {
        match value {
            Value::String(text) => Ok(text.clone()),
            Value::Number(number) => Ok(match number.as_i64() {
                Some(integer) => integer.to_string(),
                None => php::float_to_string(number.as_f64().unwrap_or_default()),
            }),
            Value::Bool(true) => Ok("1".to_owned()),
            Value::Bool(false) | Value::Null => Ok(String::new()),
            _ => Err(laravel::Error::msg("The value must be a string.")),
        }
    }

    /// A value as PHP's `sprintf('%s', ..)` prints it, or `"Array"` for a list.
    pub fn text(value: &Value) -> String {
        string(value).unwrap_or_else(|_| "Array".to_owned())
    }

    /// A value as PHP passes it to an `int` parameter under weak typing: a whole number, a float
    /// truncated, a numeric string, a boolean. What PHP's `TypeError` refuses is `Err`.
    pub fn whole_number(value: &Value) -> laravel::Result<i64> {
        match value {
            Value::Number(number) => Ok(number.as_i64().unwrap_or_else(|| {
                // PHP truncates floats too.
                number.as_f64().unwrap_or_default() as i64
            })),
            Value::String(text) => text
                .trim()
                .parse::<i64>()
                .map_err(|_| laravel::Error::msg("The value must be an integer.")),
            Value::Bool(flag) => Ok(i64::from(*flag)),
            _ => Err(laravel::Error::msg("The value must be an integer.")),
        }
    }
}

/// `(bool)` of the value at `key`, `false` when it is missing or null (`?? false` then the cast).
pub(crate) fn boolean(arguments: &Value, key: &str) -> bool {
    request::isset(arguments, key).is_some_and(php::truthy_value)
}
