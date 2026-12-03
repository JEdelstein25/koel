//! `RadioStationController`: the radio stations the user may listen to, and adding, changing and
//! deleting them, behind `radio.enabled`.
//!
//! PHP authenticates, binds the route's station (404), then runs `HandleDemoMode` for the
//! `#[DisabledInDemo]` actions (403), then `radio.enabled` (404), then validates the form request
//! (422), then authorizes (403), so the handlers do the same in that order. The form requests'
//! rules run as PHP's validator runs them: every rule of a field, reporting each failure, with
//! `nullable` fields skipped when `null`, `required` stopping its field, and `url` under `bail`.
//!
//! `GET api/radio/stations/{station}` has no controller method (PHP's 500) and stays in PHP.

use laravel::db::{self, col};
use laravel::http::{NoContent, Request, Response, StatusCode};
use laravel::prelude::*;
use laravel::validation::{InvalidInput, Sometimes, Validate, ValidationError};
use serde_json::Value;

use crate::config::koel::Koel;
use crate::helpers::php;
use crate::http::errors::{self, route_model_not_found};
use crate::http::middleware::refuse_in_demo;
use crate::http::resources;
use crate::models::{RadioStation, UlidKey, User};
use crate::policies::RadioStationPolicy;
use crate::queries::Viewer;
use crate::repositories::radio_stations;
use crate::rules::{Boolean, HasAudioContentType, SafeUrl, is_image_data, is_url};
use crate::services::license;
use crate::services::radio_service::{self as service, RadioStationCreateData, RadioStationUpdateData};
use crate::services::radio_stream;
use crate::services::streamer::audio_url_signer;

/// The fields of `RadioStationStoreRequest` and `RadioStationUpdateRequest`.
#[laravel::input]
#[validate(authenticated)]
pub struct RadioStationInput {
    url: Sometimes<Option<Value>>,
    name: Sometimes<Option<Value>>,
    logo: Sometimes<Option<Value>>,
    description: Sometimes<Option<Value>>,
    is_public: Sometimes<Option<Value>>,
    homepage_url: Sometimes<Option<Value>>,
}

/// `GET api/radio/stations`: the user's stations, and the public ones of their organization when
/// they include public media.
pub async fn index(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    if let Some(disabled) = refuse_unless_radio_enabled(&request)? {
        return Ok(disabled);
    }

    let viewer = Viewer::new(&user, license::edition().await?).await?;
    let mut data = Vec::new();
    for station in radio_stations::get_all_for_user(&viewer).await? {
        data.push(resources::radio_station(&station, &user).await?);
    }

    Ok(crate::http::php_json(&Value::Array(data)))
}

/// `POST api/radio/stations`: a new station of the user's (201).
pub async fn store(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    refuse_in_demo(&request, 403, true).await?;
    if let Some(disabled) = refuse_unless_radio_enabled(&request)? {
        return Ok(disabled);
    }

    let input: RadioStationInput = request.validate().await?;
    validate(&input, &user, None).await?;
    if !RadioStationPolicy::create(&user).await? {
        return Err(laravel::abort_with(403, "This action is unauthorized."));
    }

    let data = RadioStationCreateData {
        url: text(given(&input.url)),
        name: text(given(&input.name)),
        description: text(given(&input.description)),
        logo: optional_text(given(&input.logo)),
        // `bool $isPublic` refuses the `null` of a missing or null `is_public` (PHP's TypeError);
        // the Vue app always sends it.
        is_public: match filled(&input.is_public) {
            Some(value) => Boolean::truthy(Some(value)),
            None => {
                return Err(laravel::Error::msg(
                    "App\\Values\\Radio\\RadioStationCreateData::make(): Argument #5 ($isPublic) must be of type \
                     bool, null given",
                ));
            }
        },
        homepage_url: optional_text(given(&input.homepage_url)),
    };
    let station = service::create_radio_station(data, &user).await?;

    Ok(crate::http::php_json(&resources::radio_station(&station, &user).await?).with_status(StatusCode::CREATED))
}

/// `PUT|PATCH api/radio/stations/{station}`: replaces the station's details, and its logo unless
/// the request leaves `logo` out (an empty or null `logo` removes it).
pub async fn update(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(mut station) = RadioStation::find(UlidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "RadioStation", &id);
    };
    refuse_in_demo(&request, 403, true).await?;
    if let Some(disabled) = refuse_unless_radio_enabled(&request)? {
        return Ok(disabled);
    }

    let input: RadioStationInput = request.validate().await?;
    validate(&input, &user, Some(&station)).await?;
    user.authorize(RadioStationPolicy::update, &station).await?;

    let data = RadioStationUpdateData {
        name: text(given(&input.name)),
        url: text(given(&input.url)),
        description: text(given(&input.description)),
        // `optionalImageInput`: a present `null` is an empty string, which removes the logo.
        logo: given(&input.logo).map(|logo| text(Some(logo))),
        // `$this->boolean('is_public')`.
        is_public: Boolean::truthy(given(&input.is_public)),
        homepage_url: optional_text(given(&input.homepage_url)),
    };
    let station = service::update_radio_station(&mut station, data).await?;

    Ok(crate::http::php_json(&resources::radio_station(&station, &user).await?))
}

/// `DELETE api/radio/stations/{station}`.
pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(station) = RadioStation::find(UlidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "RadioStation", &id);
    };
    refuse_in_demo(&request, 403, true).await?;
    if let Some(disabled) = refuse_unless_radio_enabled(&request)? {
        return Ok(disabled);
    }

    user.authorize(RadioStationPolicy::delete, &station).await?;
    service::delete_radio_station(station).await?;

    Ok(NoContent.into_response())
}

/// `GET api/radio/stations/{station}/now-playing`: the last title the stream proxy parsed for the
/// station, and when it did, or nulls.
pub async fn now_playing(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(station) = RadioStation::find(UlidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "RadioStation", &id);
    };
    if let Some(disabled) = refuse_unless_radio_enabled(&request)? {
        return Ok(disabled);
    }
    user.authorize(RadioStationPolicy::access, &station).await?;

    let cached = radio_stream::metadata::get_cached(&station).await?;

    Ok(crate::http::php_json(&serde_json::json!({
        "stream_title": cached.stream_title,
        "updated_at": cached.updated_at,
    })))
}

/// `GET api/radio/stations/{station}/stream-url`: the signed `radio.stream` URL under
/// [`static_url`], valid for half an hour, as PHP's `AudioUrlSigner::signRadioStreamUrl` signs it.
pub async fn stream_url(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(station) = RadioStation::find(UlidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "RadioStation", &id);
    };
    if let Some(disabled) = refuse_unless_radio_enabled(&request)? {
        return Ok(disabled);
    }
    user.authorize(RadioStationPolicy::access, &station).await?;

    Ok(crate::http::php_json(&serde_json::json!({
        "url": audio_url_signer::sign_radio_stream_url(&station, &user),
    })))
}

/// `radio.enabled` (`EnsureRadioEnabled`): a 404 without a message, koel's 404 page for a browser.
pub(crate) fn refuse_unless_radio_enabled(request: &Request) -> laravel::Result<Option<Response>> {
    if laravel::config().section::<Koel>().radio_enabled {
        return Ok(None);
    }

    errors::abort(request, 404).map(Some)
}

/// The form request's rules: `RadioStationStoreRequest`'s, or with the station being updated,
/// `RadioStationUpdateRequest`'s, whose `logo` must be text and whose `is_public` isn't nullable.
async fn validate(input: &RadioStationInput, user: &User, updating: Option<&RadioStation>) -> laravel::Result<()> {
    let mut errors = InvalidInput::new();

    // `bail`, `required`, `url`, unique among the user's stations, `SafeUrl`, `HasAudioContentType`.
    if let Some(message) = url_error(given(&input.url), user, updating).await? {
        errors.add("url", message);
    }

    // `required`, `string`, `max:191`
    match given(&input.name) {
        None => {
            errors.add("name", "The name field is required.");
        }
        Some(name) if is_empty(name) => {
            errors.add("name", "The name field is required.");
        }
        Some(name) => {
            if !name.is_string() {
                errors.add("name", "The name must be a string.");
            }
            if size(name) > 191 {
                errors.add("name", "The name may not be greater than 191 characters.");
            }
        }
    }

    // Store: `nullable`, `ValidImageData`. Update: `string`, `sometimes`, `nullable`, `ValidImageData`.
    if let Some(logo) = filled(&input.logo) {
        if updating.is_some() && !logo.is_string() {
            errors.add("logo", "The logo must be a string.");
        }
        if !php::string(logo).is_some_and(|logo| is_image_data(&logo)) {
            errors.add("logo", "Invalid image for logo");
        }
    }

    // `sometimes`, `nullable`, `string`
    if let Some(description) = filled(&input.description)
        && !description.is_string()
    {
        errors.add("description", "The description must be a string.");
    }

    // Store: `boolean`, `nullable`. Update: `boolean`, which a sent `null` fails.
    let is_public = if updating.is_some() {
        given(&input.is_public)
    } else {
        filled(&input.is_public)
    };
    if let Some(is_public) = is_public
        && !is_boolean(is_public)
    {
        errors.add("is_public", "The is public field must be true or false.");
    }

    // `sometimes`, `nullable`, `url`
    if let Some(homepage_url) = filled(&input.homepage_url)
        && !homepage_url.as_str().is_some_and(is_url)
    {
        errors.add("homepage_url", "The homepage url format is invalid.");
    }

    if errors.is_empty() { Ok(()) } else { Err(errors.into()) }
}

/// The first failure of `ValidatesRadioStationUrl`'s rules, which `bail` stops at.
async fn url_error(
    url: Option<&Value>,
    user: &User,
    updating: Option<&RadioStation>,
) -> laravel::Result<Option<String>> {
    let Some(url) = url.filter(|url| !is_empty(url)) else {
        return Ok(Some("The url field is required.".to_owned()));
    };
    let Some(url) = url.as_str().filter(|url| is_url(url)) else {
        return Ok(Some("The url format is invalid.".to_owned()));
    };
    let url = url.to_owned();

    // `Rule::unique('radio_stations')->where('user_id', ..)->ignore($stationBeingUpdated)`
    let mut taken = db::table("radio_stations")
        .filter(col("url").eq(url.as_str()))
        .filter(col("user_id").eq(user.id));
    if let Some(station) = updating {
        taken = taken.filter(col("id").ne(station.id.as_str()));
    }
    if taken.count().await? > 0 {
        return Ok(Some("The url has already been taken.".to_owned()));
    }

    if let Some(message) = rule_error(SafeStationUrl { url: url.clone() }).await? {
        return Ok(Some(message));
    }

    rule_error(AudioStationUrl { url }).await
}

#[derive(Validate)]
struct SafeStationUrl {
    #[validate(SafeUrl)]
    url: String,
}

#[derive(Validate)]
struct AudioStationUrl {
    #[validate(HasAudioContentType)]
    url: String,
}

/// The message a URL rule gives `url`, or `None` when it passes.
async fn rule_error(input: impl Validate + Sync) -> laravel::Result<Option<String>> {
    match input.validate().await {
        Ok(()) => Ok(None),
        Err(ValidationError::Invalid(errors)) => Ok(errors
            .errors()
            .get("url")
            .and_then(|messages| messages.first())
            .map(ToString::to_string)),
        Err(ValidationError::Failed(error)) => Err(error),
    }
}

/// Laravel's `boolean`: `true`, `false`, `0`, `1`, `"0"` or `"1"`.
fn is_boolean(value: &Value) -> bool {
    match value {
        Value::Bool(_) => true,
        Value::Number(number) => matches!(number.as_i64(), Some(0 | 1)),
        Value::String(text) => matches!(text.as_str(), "0" | "1"),
        _ => false,
    }
}

/// Laravel's `getSize` without a `numeric` rule: an array's count, else the text's length.
fn size(value: &Value) -> usize {
    match value {
        Value::Array(items) => items.len(),
        Value::Object(fields) => fields.len(),
        value => php::string(value).unwrap_or_default().chars().count(),
    }
}

/// A field as Laravel's rules see it: `None` when the request leaves it out, `Value::Null` when
/// it sends `null` (or blank text, which the input middleware turns into `null`).
fn given(field: &Sometimes<Option<Value>>) -> Option<&Value> {
    match field {
        Sometimes::Missing => None,
        Sometimes::Present(value) => Some(value.as_ref().unwrap_or(&Value::Null)),
    }
}

/// A present, non-null field, the only kind a `nullable` field's other rules check.
fn filled(field: &Sometimes<Option<Value>>) -> Option<&Value> {
    given(field).filter(|value| !value.is_null())
}

/// `(string) $value`, as `$request->string()` reads it; a missing value is empty text. Validation
/// leaves only text and `null` here.
fn text(value: Option<&Value>) -> String {
    value.and_then(php::string).unwrap_or_default()
}

/// A `?string` parameter set from the input: `None` for a missing or null value.
fn optional_text(value: Option<&Value>) -> Option<String> {
    value.filter(|value| !value.is_null()).and_then(php::string)
}

/// What `required` refuses: null, blank text, an empty array.
fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.trim().is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        _ => false,
    }
}
