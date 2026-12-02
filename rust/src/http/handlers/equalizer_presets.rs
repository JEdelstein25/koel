//! `EqualizerPresetController`: the signed-in user's own equalizer presets.
//!
//! `StoreEqualizerPresetRequest` is checked the way Laravel's validator runs its rules, so odd
//! input gets PHP's errors: every failing rule of a field is reported unless `required` failed,
//! sizes are a number's value, an array's count or a text's length, and `gains.*` covers each
//! item of `gains`, a list or an object, named by its key as it is.

use laravel::http::{NoContent, Request, Response};
use laravel::prelude::*;
use laravel::validation::InvalidInput;
use serde_json::{Map, Value};

use crate::helpers::php;
use crate::http::trim_input;
use crate::models::User;
use crate::models::user_preferences::EqualizerPreset;
use crate::services::equalizer_preset_service;

#[laravel::input]
pub struct StorePreset {
    name: Option<Value>,
    preamp: Option<Value>,
    gains: Option<Value>,
}

/// `POST api/me/equalizer-presets`: saves the preset under a new ID and answers with it as plain
/// JSON (200).
pub async fn store(Authenticated(mut user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let input: StorePreset = request.parse()?;
    let (name, preamp, gains) = (normalize(input.name), normalize(input.preamp), normalize(input.gains));
    validate(name.as_ref(), preamp.as_ref(), gains.as_ref())?;

    let preset = EqualizerPreset {
        id: None,
        name: name.as_ref().and_then(Value::as_str).map(str::to_owned),
        // `(float) $request->preamp`, a number or numeric text once validated.
        preamp: preamp.as_ref().and_then(php::numeric).unwrap_or_default(),
        gains: items(gains.as_ref()).map(|(_, gain)| float_or_int(gain)).collect(),
    };
    let saved = equalizer_preset_service::add_preset_for_user(&mut user, preset).await?;

    Ok(crate::http::php_json(&serde_json::to_value(saved)?))
}

/// `DELETE api/me/equalizer-presets/{id}`: removes the preset, answering 204 even when the user has
/// none with that ID.
pub async fn destroy(
    Authenticated(mut user): Authenticated<User>,
    Params(id): Params<String>,
) -> laravel::Result<NoContent> {
    equalizer_preset_service::remove_preset_for_user(&mut user, &id).await?;

    Ok(NoContent)
}

/// `make()` passes each (validated) gain to a `float|int` parameter, then casts it to float:
/// integer text becomes an int first, so `"-0"` is `0`, not `-0`; other numeric text a float.
fn float_or_int(gain: &Value) -> f64 {
    if let Value::String(text) = gain {
        let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
        if !digits.is_empty()
            && digits.bytes().all(|byte| byte.is_ascii_digit())
            && let Ok(integer) = text.parse::<i64>()
        {
            #[allow(clippy::cast_precision_loss, reason = "PHP's (float) of an int")]
            return integer as f64;
        }
    }

    php::numeric(gain).unwrap_or_default()
}

/// `name`: required, string; `preamp`: required, numeric, between:-20,20; `gains`: required,
/// array, size:10; `gains.*`: required, numeric, between:-20,20.
fn validate(name: Option<&Value>, preamp: Option<&Value>, gains: Option<&Value>) -> laravel::Result<()> {
    let mut errors = InvalidInput::new();

    if required(&mut errors, "name", name) && !matches!(name, Some(Value::String(_))) {
        errors.add("name", "The name must be a string.");
    }
    if required(&mut errors, "preamp", preamp) {
        numeric_between(&mut errors, "preamp", preamp);
    }
    if required(&mut errors, "gains", gains) {
        if !matches!(gains, Some(Value::Array(_) | Value::Object(_))) {
            errors.add("gains", "The gains must be an array.");
        }
        if size(gains, false).is_none_or(|size| size != 10.0) {
            errors.add("gains", "The gains must contain 10 items.");
        }
    }
    for (attribute, gain) in wildcard_items(gains) {
        if required(&mut errors, &attribute, Some(gain)) {
            numeric_between(&mut errors, &attribute, Some(gain));
        }
    }

    if errors.is_empty() { Ok(()) } else { Err(errors.into()) }
}

/// Laravel's `validateRequired`, adding its error. Returns whether the field passed.
fn required(errors: &mut InvalidInput, attribute: &str, value: Option<&Value>) -> bool {
    let present = match value {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !php::trim(text).is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(fields)) => !fields.is_empty(),
        Some(_) => true,
    };
    if !present {
        errors.add(attribute, format!("The {attribute} field is required."));
    }

    present
}

/// `numeric` and `between:-20,20`, both reported.
fn numeric_between(errors: &mut InvalidInput, attribute: &str, value: Option<&Value>) {
    if value.and_then(php::numeric).is_none() {
        errors.add(attribute, format!("The {attribute} must be a number."));
    }
    if size(value, true).is_none_or(|size| !(-20.0..=20.0).contains(&size)) {
        errors.add(attribute, format!("The {attribute} must be between -20 and 20."));
    }
}

/// Laravel's `getSize` as `BigNumber` compares it, or `None` where `BigNumber` throws (and the
/// rule fails). With a numeric rule a number's size is its value: its text, `(string)` with PHP's
/// 14 digits for a float, read exactly ([`exact_number`]). Otherwise it is an array's count or
/// the length of the value as text.
fn size(value: Option<&Value>, has_numeric_rule: bool) -> Option<f64> {
    let value = value?;
    if has_numeric_rule && php::numeric(value).is_some() {
        return match value {
            Value::Number(number) if number.is_f64() => exact_number(&php::float_repr(number.as_f64()?, Some(14), 'E')),
            Value::Number(number) => exact_number(&number.to_string()),
            Value::String(text) => exact_number(php::trim(text)),
            _ => None,
        };
    }
    #[allow(clippy::cast_precision_loss, reason = "counts and lengths are small")]
    Some(match value {
        Value::Array(items) => items.len() as f64,
        Value::Object(fields) => fields.len() as f64,
        Value::Number(number) => {
            let text = match number.as_f64() {
                Some(float) if number.is_f64() => php::float_repr(float, Some(14), 'E'),
                _ => number.to_string(),
            };
            text.len() as f64
        }
        Value::String(text) => text.chars().count() as f64,
        Value::Bool(true) => 1.0,
        Value::Bool(false) | Value::Null => 0.0,
    })
}

/// A numeric text as `BigNumber` reads it, reduced to what comparing it with ±20 needs: 21 for
/// anything beyond 20 in size, however slightly (`20.000000000000000001`), and the value itself
/// otherwise. `None` for an exponent beyond ±1000, which Laravel refuses.
fn exact_number(text: &str) -> Option<f64> {
    let (negative, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, exponent.parse::<i64>().ok()?),
        None => (unsigned, 0),
    };
    if !(-1000..=1000).contains(&exponent) {
        return None;
    }
    let (integral, fractional) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{integral}{fractional}");
    let point = i64::try_from(integral.len()).ok()? + exponent;

    // The digits before the decimal point, and whether any digit after it isn't zero.
    let (whole, fraction): (String, &str) = if point <= 0 {
        (String::new(), &digits)
    } else {
        let point = usize::try_from(point).ok()?;
        if point >= digits.len() {
            (format!("{digits}{}", "0".repeat(point - digits.len())), "")
        } else {
            (digits[..point].to_owned(), &digits[point..])
        }
    };
    let whole = whole.trim_start_matches('0');
    let beyond = whole.len() > 2
        || whole.parse::<u32>().unwrap_or_default() > 20
        || (whole == "20" && fraction.bytes().any(|digit| digit != b'0'));
    if beyond {
        return Some(if negative { -21.0 } else { 21.0 });
    }

    text.parse().ok()
}

/// The `(key, value)` items of an array or object, in order.
fn items(value: Option<&Value>) -> Box<dyn Iterator<Item = (String, &Value)> + '_> {
    match value {
        Some(Value::Array(items)) => Box::new(items.iter().enumerate().map(|(index, item)| (index.to_string(), item))),
        Some(Value::Object(fields)) => Box::new(fields.iter().map(|(key, item)| (key.clone(), item))),
        _ => Box::new(std::iter::empty()),
    }
}

/// The attributes `gains.*` expands to, with their values: one per key of `gains`, an empty key or
/// one with a dot included (Laravel's validator escapes dots).
fn wildcard_items(gains: Option<&Value>) -> Vec<(String, &Value)> {
    items(gains)
        .map(|(key, value)| (format!("gains.{key}"), value))
        .collect()
}

/// koel's `TrimStrings` and `ConvertEmptyStringsToNull`, through nested values.
fn normalize(value: Option<Value>) -> Option<Value> {
    fn walk(value: Value) -> Value {
        match value {
            Value::String(text) => match trim_input(&text) {
                "" => Value::Null,
                trimmed => Value::String(trimmed.to_owned()),
            },
            Value::Array(items) => Value::Array(items.into_iter().map(walk).collect()),
            Value::Object(fields) => Value::Object(
                fields
                    .into_iter()
                    .map(|(key, value)| (key, walk(value)))
                    .collect::<Map<_, _>>(),
            ),
            other => other,
        }
    }

    value.map(walk)
}
