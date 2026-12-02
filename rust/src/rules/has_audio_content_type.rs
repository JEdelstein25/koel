//! Port of `App\Rules\HasAudioContentType`.

use laravel::validation::{Field, RuleError, ValidationRule};

use crate::services::safe_http::{SafeHttp, SafeHttpError};

/// Accepts a URL whose response has an `audio/*` content type. Pair it with
/// [`SafeUrl`](super::SafeUrl) and `bail` on the field, so it never runs on a URL the safety check
/// already rejected.
pub struct HasAudioContentType;

impl ValidationRule for HasAudioContentType {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        let url = field.value.and_then(|value| value.as_str()).unwrap_or_default();
        let http = laravel::resolve::<SafeHttp>().await?;

        match content_type(&http, url).await {
            Ok(Some(content_type)) if content_type.starts_with("audio/") => Ok(()),
            Ok(_) => Err(RuleError::invalid(format!(
                "The {} doesn't look like a valid radio station URL.",
                field.name
            ))),
            Err(SafeHttpError::UnsafeUrl { .. }) => Err(field.reject("The :attribute must point to a public URL.")),
            // PHP writes the field's raw name here, not the `:attribute` placeholder.
            Err(_) => Err(RuleError::invalid(format!("The {} couldn't be reached.", field.name))),
        }
    }
}

/// `HEAD` first; many streaming servers (Shoutcast, Icecast) don't answer it, so when it fails or
/// isn't successful, a streamed `GET` with ICY headers, whatever its status. An unsafe URL never
/// falls back: it is blocked, not `HEAD`-incompatible.
async fn content_type(http: &SafeHttp, url: &str) -> Result<Option<String>, SafeHttpError> {
    match http.head(url).await {
        Ok(response) if response.successful() => return Ok(response.header("Content-Type").map(str::to_owned)),
        Err(error @ SafeHttpError::UnsafeUrl { .. }) => return Err(error),
        Ok(_) | Err(_) => {}
    }

    let response = http.with_headers([("Icy-MetaData", "1")]).get_as_stream(url).await?;

    Ok(response.header("Content-Type").map(str::to_owned))
}
