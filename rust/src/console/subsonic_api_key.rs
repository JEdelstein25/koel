//! `koel:subsonic:apikey {email}`: app/Console/Commands/Subsonic/ShowApiKeyCommand.php.

use laravel::console::{Console, command};

use super::output::ArtisanOutput;
use crate::repositories::users;

/// Symfony's `Command::FAILURE`.
const FAILURE: u8 = 1;

/// Show a user's Subsonic API key
#[command("koel:subsonic:apikey")]
pub async fn show_subsonic_api_key(
    /// The user's email address.
    email: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    let Some(user) = users::find_one_by_email(&email).await? else {
        console.error_line("The user account cannot be found.");

        return Ok(FAILURE);
    };

    console.plain_line(user.subsonic_api_key.as_deref().map(String::as_str).unwrap_or_default());

    Ok(0)
}
