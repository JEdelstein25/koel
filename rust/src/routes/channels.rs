//! routes/channels.php: who may subscribe to koel's private channels. `POST /api/broadcasting/auth`
//! (`app::http::handlers::broadcasting`) signs the subscriptions these allow.

use laravel::auth::Authenticated;
use laravel::broadcast::Channels;
use laravel::prelude::*;

use crate::models::User;

pub fn routes(channel: &mut Channels) {
    // Upload results (`app::events`)...
    channel.private("user.{publicId}", user);
    // Remote control is peer-to-peer: a user's devices exchange client-* events here and the server
    // never sees them.
    channel.private("koel.{publicId}", remote_control);
}

/// PHP looks the channel's user up with `firstOrFail`, so an unknown public ID answers `404`, not
/// `403`.
async fn user(Params(public_id): Params<String>, user: Authenticated<User>) -> laravel::Result<bool> {
    if !User::query()
        .filter(User::public_id.eq(public_id.clone()))
        .exists()
        .await?
    {
        return Err(laravel::abort_with(
            404,
            r"No query results for model [App\Models\User].",
        ));
    }

    Ok(user.public_id.as_deref() == Some(public_id.as_str()))
}

async fn remote_control(Params(public_id): Params<String>, user: Authenticated<User>) -> bool {
    user.public_id.as_deref() == Some(public_id.as_str())
}
