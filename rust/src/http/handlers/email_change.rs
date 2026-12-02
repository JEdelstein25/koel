//! `ConfirmEmailChangeController`: applies an email change from the link mailed to the new address.

use laravel::http::{Request, Response};
use laravel::prelude::*;
use laravel::validation::Validate;

use crate::http::errors::route_model_not_found;
use crate::http::query_input;
use crate::repositories::users;
use crate::services::email_change_service::{self, EmailChangeResult};
use crate::services::streamer::audio_url_signer::has_valid_relative_signature_while_ignoring;

/// `ConfirmEmailChangeRequest`, which reads only the query string, so an address sent in the body
/// is never applied.
#[derive(Validate)]
struct ConfirmEmailChange {
    #[validate(required, email)]
    email: String,
    #[validate(required)]
    current: String,
    #[validate(required)]
    token: String,
}

/// `POST api/email-change/confirm/{user}` (`signed:relative`, `throttle:10,1`).
pub async fn confirm(Params(public_id): Params<String>, request: Request) -> laravel::Result<Response> {
    // SubstituteBindings runs before the signature check...
    let Some(mut user) = users::find_one_by_public_id(&public_id).await? else {
        return route_model_not_found(&request, "User", &public_id);
    };

    if !has_valid_relative_signature_while_ignoring(&request, &[]) {
        return Err(laravel::abort_with(403, "Invalid signature."));
    }

    let input = ConfirmEmailChange {
        email: query_input(&request, "email").unwrap_or_default(),
        current: query_input(&request, "current").unwrap_or_default(),
        token: query_input(&request, "token").unwrap_or_default(),
    };
    input.validate().await?;

    match email_change_service::confirm_change(&mut user, &input.email, &input.current, &input.token).await? {
        EmailChangeResult::Changed => Ok(StatusCode::NO_CONTENT.into_response()),
        EmailChangeResult::Taken => Err(laravel::abort(409)),
        EmailChangeResult::Outdated | EmailChangeResult::SingleSignOn => Err(laravel::abort(403)),
    }
}
