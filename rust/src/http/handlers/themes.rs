//! `ThemeController` (`#[RequiresPlus]`): the user's custom themes.

use laravel::http::{NoContent, Request, Response, StatusCode};
use laravel::prelude::*;
use laravel::validation::{Field, InputValue, RuleError, ValidationRule};

use crate::helpers::php;
use crate::http::errors::route_model_not_found;
use crate::http::middleware::refuse_unless_plus;
use crate::http::resources;
use crate::models::{Theme, User};
use crate::policies::ThemePolicy;
use crate::repositories::themes;
use crate::rules::ValidImageData;
use crate::services::html_purifier::purify;
use crate::services::theme_service::{self, ThemeCreateData};

/// `GET api/themes`: the user's themes, newest first.
pub async fn index(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    let themes: Vec<_> = themes::get_all_by_user(user.id)
        .await?
        .iter()
        .map(resources::theme)
        .collect();

    Ok(crate::http::php_json(&themes.into()))
}

/// `ThemeStoreRequest`.
#[laravel::input]
#[validate(authenticated)]
pub struct StoreTheme {
    #[validate(required, max_length(191))]
    name: String,
    fg_color: Option<String>,
    bg_color: Option<String>,
    font_family: Option<String>,
    #[validate(Numeric)]
    font_size: Option<serde_json::Value>,
    #[validate(ValidImageData)]
    bg_image: Option<String>,
    highlight_color: Option<String>,
}

/// Laravel's `numeric` rule: a number, or text PHP's `is_numeric` accepts.
struct Numeric;

impl ValidationRule for Numeric {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        let numeric = match field.value {
            None | Some(InputValue::Null | InputValue::Number(_)) => true,
            Some(InputValue::String(text)) => php::numeric(&text.as_str().into()).is_some(),
            Some(_) => false,
        };

        if numeric {
            Ok(())
        } else {
            Err(field.reject("The :attribute must be a number."))
        }
    }
}

/// `POST api/themes`: creates a theme (201). The colors and font family go through HTMLPurifier,
/// as `ThemeStoreRequest::toDto()` does; the name doesn't.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    Valid(input): Valid<StoreTheme>,
) -> laravel::Result<Response> {
    // `$this->string(..)`: a missing or null field is empty text.
    let purified = |value: Option<String>| purify(&value.unwrap_or_default());

    let data = ThemeCreateData {
        name: input.name,
        fg_color: purified(input.fg_color),
        bg_color: purified(input.bg_color),
        bg_image: input.bg_image.unwrap_or_default(),
        highlight_color: purified(input.highlight_color),
        font_family: purified(input.font_family),
        // `$this->float('font_size')`: 0.0 when missing.
        font_size: input.font_size.as_ref().and_then(php::numeric).unwrap_or(0.0),
    };

    let theme = theme_service::create_theme(&user, data).await?;

    Ok(crate::http::php_json(&resources::theme(&theme)).with_status(StatusCode::CREATED))
}

/// `DELETE api/themes/{theme}`: the theme's owner deletes it, with its images.
pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(theme) = Theme::query().filter(Theme::id.eq(id.as_str())).first().await? else {
        return route_model_not_found(&request, "Theme", &id);
    };
    if let Some(refused) = refuse_unless_plus(&request, 404).await? {
        return Ok(refused);
    }
    user.authorize(ThemePolicy::own, &theme).await?;

    theme_service::delete_theme(theme).await?;

    Ok(NoContent.into_response())
}
