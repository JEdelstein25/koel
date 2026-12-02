//! Port of `App\Rules\SafeUrl`.

use laravel::validation::{Field, RuleError, ValidationRule};
use url::{ParseError as UrlParseError, Url};

use crate::services::safe_http::{SafeHttp, SafeHttpError};

/// Accepts a URL only when it, and every redirect target, resolves to public addresses, by
/// requesting it with [`SafeHttp`]: `HEAD` first, then a streamed `GET` for servers that don't
/// answer `HEAD`.
pub struct SafeUrl;

const NOT_PUBLIC: &str = "The :attribute must point to a public URL.";

impl ValidationRule for SafeUrl {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        let value = field.value.and_then(|value| value.as_str()).unwrap_or_default();

        match Url::parse(value) {
            Ok(url) if matches!(url.scheme(), "http" | "https") => {}
            // PHP's URI parser reads a URL without a scheme, such as `example.com/feed`, as a path...
            Ok(_) | Err(UrlParseError::RelativeUrlWithoutBase) => {
                return Err(field.reject("The :attribute must use HTTP or HTTPS."));
            }
            Err(_) => return Err(field.reject("The :attribute is not a valid URL.")),
        }

        let http = laravel::resolve::<SafeHttp>().await?;

        match http.head(value).await {
            Ok(_) => Ok(()),
            Err(SafeHttpError::UnsafeUrl { .. }) => Err(field.reject(NOT_PUBLIC)),
            Err(_) => match http.get_as_stream(value).await {
                Ok(_) => Ok(()),
                Err(SafeHttpError::UnsafeUrl { .. }) => Err(field.reject(NOT_PUBLIC)),
                // PHP writes the field's raw name here, not the `:attribute` placeholder...
                Err(_) => Err(RuleError::invalid(format!("The {} couldn't be reached.", field.name))),
            },
        }
    }
}
