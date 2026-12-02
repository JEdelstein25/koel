//! `ListenBrainzTokenController`: connecting and disconnecting the user's ListenBrainz account.

use laravel::http::NoContent;
use laravel::prelude::*;
use laravel::validation::invalid;

use crate::models::User;
use crate::services::integrations::listenbrainz_service as listenbrainz;

#[laravel::input]
#[validate(authenticated)]
pub struct SetToken {
    #[validate(bail, required)]
    token: String,
}

/// `POST api/listenbrainz/token`: stores the token once ListenBrainz accepts it
/// (`ValidListenBrainzToken`, which runs only when the token is a non-empty string).
pub async fn store(
    Authenticated(mut user): Authenticated<User>,
    Valid(input): Valid<SetToken>,
) -> laravel::Result<NoContent> {
    if !listenbrainz::validate_token(&input.token).await {
        invalid!(token => "Invalid ListenBrainz token.");
    }
    listenbrainz::set_user_token(&mut user, Some(&input.token)).await?;

    Ok(NoContent)
}

/// `DELETE api/listenbrainz/token`: forgets the user's token.
pub async fn destroy(Authenticated(mut user): Authenticated<User>) -> laravel::Result<NoContent> {
    listenbrainz::set_user_token(&mut user, None).await?;

    Ok(NoContent)
}
