//! `ActivateLicenseController`: `POST api/licenses/activate`.

use laravel::http::NoContent;
use laravel::prelude::*;

use crate::models::User;
use crate::policies::LicensePolicy;
use crate::services::license::LicenseService;

/// `ActivateLicenseRequest`: `required` and `string` (a blank or null key fails only `required`).
#[laravel::input]
#[validate(authenticated)]
pub struct ActivateLicense {
    #[validate(bail, required)]
    key: String,
}

/// Activates the key once the request is valid, for those who manage settings while koel is
/// Community (403 otherwise). A failed activation is PHP's uncaught
/// `FailedToActivateLicenseException`, a 500.
pub async fn activate(
    Authenticated(user): Authenticated<User>,
    Valid(input): Valid<ActivateLicense>,
) -> laravel::Result<NoContent> {
    user.authorize(LicensePolicy::activate, ()).await?;

    LicenseService::activate(&input.key).await?;

    Ok(NoContent)
}
