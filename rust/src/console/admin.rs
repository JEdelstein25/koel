//! The admin user commands of app/Console/Commands/Admin.

use laravel::console::{Console, command};

use super::output::ArtisanOutput;
use crate::repositories::users;
use crate::services::{authentication_service, token_manager};

/// Change a user's password
#[command("koel:admin:change-password")]
pub async fn change_password(
    /// The user's email. If empty, will get the default admin user.
    email: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let user = match email.filter(|email| !email.is_empty()) {
        Some(email) => users::find_one_by_email(&email).await?,
        None => Some(users::get_or_create_first_admin().await?),
    };
    let Some(mut user) = user else {
        console.error_line("The user account cannot be found.");

        return Ok(1);
    };

    console.comment_line(format!(
        "Changing the user's password (ID: {}, email: {})",
        user.id, user.email
    ));

    let password = ask_for_password(console).await?;
    authentication_service::change_password(&mut user, &password).await?;
    token_manager::destroy_tokens(&user).await?;

    console.comment_line("Alrighty, the new password has been saved. Enjoy! 👌");

    Ok(0)
}

/// app/Console/Commands/Concerns/AskForPassword.php: asks until the password and its confirmation
/// match.
async fn ask_for_password(console: &mut Console) -> laravel::Result<String> {
    loop {
        let password = console.password("Your desired password").await?;
        if password.is_empty() {
            console.error_line("Passwords cannot be empty. You know that.");
            continue;
        }

        let confirmed = console.password("Again, just to be sure").await?;
        if confirmed.is_empty() {
            continue;
        }
        if password != confirmed {
            console.error_line("The passwords do not match. Try again maybe?");
            continue;
        }

        return Ok(password);
    }
}
