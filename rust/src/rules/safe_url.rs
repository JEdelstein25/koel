//! Port of `App\Rules\SafeUrl`.

use laravel::validation::{Field, InputValue, RuleError, ValidationRule};
use url::{ParseError as UrlParseError, Url};

use crate::services::safe_http::{SafeHttp, SafeHttpError};

/// Accepts a URL only when it, and every redirect target, resolves to public addresses, by
/// requesting it with [`SafeHttp`]: `HEAD` first, then a streamed `GET` for servers that don't
/// answer `HEAD`.
pub struct SafeUrl;

const NOT_PUBLIC: &str = "The :attribute must point to a public URL.";

/// Why a URL fails the rule.
enum Failure {
    /// The message, with the `:attribute` placeholder.
    Message(&'static str),
    /// Neither request reached the server.
    Unreachable,
}

impl SafeUrl {
    /// Whether `value` passes the rule, for callers that validate by hand, such as the Subsonic
    /// endpoints.
    pub async fn passes(value: &str) -> laravel::Result<bool> {
        Ok(check(value).await?.is_none())
    }
}

async fn check(value: &str) -> laravel::Result<Option<Failure>> {
    match Url::parse(value) {
        Ok(url) if matches!(url.scheme(), "http" | "https") => {}
        // PHP's URI parser reads a URL without a scheme, such as `example.com/feed`, as a path...
        Ok(_) | Err(UrlParseError::RelativeUrlWithoutBase) => {
            return Ok(Some(Failure::Message("The :attribute must use HTTP or HTTPS.")));
        }
        Err(_) => return Ok(Some(Failure::Message("The :attribute is not a valid URL."))),
    }

    let http = laravel::resolve::<SafeHttp>().await?;

    Ok(match http.head(value).await {
        Ok(_) => None,
        Err(SafeHttpError::UnsafeUrl { .. }) => Some(Failure::Message(NOT_PUBLIC)),
        Err(_) => match http.get_as_stream(value).await {
            Ok(_) => None,
            Err(SafeHttpError::UnsafeUrl { .. }) => Some(Failure::Message(NOT_PUBLIC)),
            Err(_) => Some(Failure::Unreachable),
        },
    })
}

impl ValidationRule for SafeUrl {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        // `(string) $value` of an array warns, which `Uri::of`'s catch turns into this.
        if matches!(field.value, Some(InputValue::Array(_) | InputValue::Object(_))) {
            return Err(field.reject("The :attribute is not a valid URL."));
        }
        let value = field.value.and_then(|value| value.as_str()).unwrap_or_default();

        match check(value).await? {
            None => Ok(()),
            Some(Failure::Message(message)) => Err(field.reject(message)),
            // PHP writes the field's raw name here, not the `:attribute` placeholder...
            Some(Failure::Unreachable) => Err(RuleError::invalid(format!("The {} couldn't be reached.", field.name))),
        }
    }
}
