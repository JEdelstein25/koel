//! `UpdateMediaPathController` and `UpdateBrandingController`: the install's media path and the
//! organization's branding (`#[RequiresPlus]`, which the route's middleware applies).
//!
//! PHP validates the form request (422) before the controller checks `MANAGE_SETTINGS` (403), so
//! the handlers do the same in that order. The rules are checked here the way PHP's validator runs
//! them on the input after koel's `TrimStrings` and `ConvertEmptyStringsToNull`, every failure
//! reported.

use std::path::{Path, PathBuf};

use laravel::http::{Request, Response};
use laravel::prelude::*;
use laravel::validation::{InvalidInput, Sometimes};
use serde_json::Value;

use crate::config::koel::Koel;
use crate::helpers::php;
use crate::http::normalize_input;
use crate::media::scanning::configuration::ScanConfiguration;
use crate::media::scanning::{directory_scanner, thread};
use crate::models::{Organization, Permission, User};
use crate::rules::is_image_data;
use crate::services::{license, setting_service};

#[laravel::input]
#[validate(authenticated)]
pub struct UpdateMediaPath {
    path: Sometimes<Option<Value>>,
}

/// `PUT api/settings/media-path`: stores the canonical path, then scans it for the current user,
/// with new songs public. 204.
pub async fn update_media_path(
    Authenticated(user): Authenticated<User>,
    request: Request,
) -> laravel::Result<Response> {
    let input: UpdateMediaPath = request.validate().await?;
    let path = given(input.path);
    validate_media_path(path.as_ref())?;

    if !user.has_permission_to(Permission::ManageSettings).await? {
        return Err(laravel::abort(403));
    }

    // Validation skips a missing path, which PHP then passes to `updateMediaPath(string $path)`.
    let Some(Value::String(path)) = path else {
        return Err(laravel::Error::msg(
            "TypeError: updateMediaPath() takes a string, null given",
        ));
    };

    let directory = setting_service::update_media_path(&path).await?;
    let config = ScanConfiguration {
        make_public: true,
        edition: license::edition().await?,
        ..ScanConfiguration::new(user.id)
    };
    let directory = PathBuf::from(directory);
    thread::run(move || async move { directory_scanner::scan(&directory, &config, 1, |_| {}).await }).await?;

    Ok(StatusCode::NO_CONTENT.into_response())
}

/// `UpdateMediaPathRequest`: `Rule::string()` and `MediaPath`, on a path that is present.
fn validate_media_path(path: Option<&Value>) -> laravel::Result<()> {
    let Some(path) = path else {
        return Ok(());
    };
    let mut errors = InvalidInput::new();

    if !path.is_string() {
        errors.add("path", "The path must be a string.");
    }

    // `MediaPath`: with local storage, `$value && File::isDirectory($value) && File::isReadable(..)`.
    if laravel::config().section::<Koel>().storage_driver != "local" {
        errors.add("path", "Media path is not required for non-local storage.");
    } else {
        let passes = match path {
            // `is_dir` of a (non-empty, so truthy) array is PHP's TypeError.
            Value::Array(items) if !items.is_empty() => {
                return Err(laravel::Error::msg("TypeError: is_dir() takes a string, array given"));
            }
            Value::Object(fields) if !fields.is_empty() => {
                return Err(laravel::Error::msg("TypeError: is_dir() takes a string, array given"));
            }
            Value::String(path) if php::truthy(path) => Path::new(path).is_dir() && std::fs::read_dir(path).is_ok(),
            // Numbers and `true` name relative paths in PHP's public directory, none of which is a
            // media directory; the rest is falsy.
            _ => false,
        };
        if !passes {
            errors.add("path", "Media path is required for local storage.");
        }
    }

    if errors.is_empty() { Ok(()) } else { Err(errors.into()) }
}

#[laravel::input]
#[validate(authenticated)]
pub struct UpdateBranding {
    name: Sometimes<Option<Value>>,
    logo: Sometimes<Option<Value>>,
    cover: Sometimes<Option<Value>>,
}

/// `PUT api/settings/branding`: writes the organization's name, logo and cover. 204.
pub async fn update_branding(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let organization = Organization::find_or_fail(user.organization_id.clone()).await?;
    let input: UpdateBranding = request.validate().await?;
    let name = given(input.name);
    let logo = given(input.logo);
    let cover = given(input.cover);
    let current = setting_service::get_branding(&organization).await?;

    let mut errors = InvalidInput::new();
    // `required`, then `string`: Laravel stops at a failed implicit rule such as `required`.
    let filled = match &name {
        None | Some(Value::Null) => false,
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(fields)) => !fields.is_empty(),
        Some(_) => true,
    };
    if !filled {
        errors.add("name", "The name field is required.");
    } else if name.as_ref().is_some_and(|name| !name.is_string()) {
        errors.add("name", "The name must be a string.");
    }
    // `sometimes`, `nullable`, `string`, and `ValidImageData` unless it's the current image.
    for (field, image, current) in [
        ("logo", &logo, current.logo.as_deref()),
        ("cover", &cover, current.cover.as_deref()),
    ] {
        let Some(image) = image.as_ref().filter(|image| !image.is_null()) else {
            continue;
        };
        if !image.is_string() {
            errors.add(field, format!("The {field} must be a string."));
        }
        // PHP's `$input->get($field) !== $currentBranding->$field`.
        let changed = image.as_str().is_none_or(|image| Some(image) != current);
        if changed && !php::string(image).is_some_and(|image| is_image_data(&image)) {
            errors.add(field, format!("Invalid image for {field}"));
        }
    }
    if !errors.is_empty() {
        return Err(errors.into());
    }

    if !user.has_permission_to(Permission::ManageSettings).await? {
        return Err(laravel::abort(403));
    }

    let text = |value: &Option<Value>| value.as_ref().and_then(Value::as_str).map(str::to_owned);
    setting_service::update_branding(
        &organization,
        &text(&name).expect("a validated name"),
        text(&logo).as_deref(),
        text(&cover).as_deref(),
    )
    .await?;

    Ok(StatusCode::NO_CONTENT.into_response())
}

/// A field as Laravel's rules see it, after koel's `TrimStrings` and `ConvertEmptyStringsToNull`:
/// `None` when the request leaves it out, `Value::Null` when it sends `null` or blank text.
fn given(field: Sometimes<Option<Value>>) -> Option<Value> {
    match field {
        Sometimes::Missing => None,
        Sometimes::Present(value) => normalize_input(Some(value.unwrap_or(Value::Null))),
    }
}
