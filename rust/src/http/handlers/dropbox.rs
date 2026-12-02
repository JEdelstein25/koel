//! Port of `App\Http\Controllers\AuthorizeDropboxController`: `GET dropbox/authorize/{key}`, which
//! the Dropbox setup instructions open to authorize koel's Dropbox app (Plus only).

use laravel::http::{Response, StatusCode, header};
use laravel::prelude::*;

/// Redirects to Dropbox's authorization page for the app key, put in the URL as it came, the way
/// `redirect()->away()` does (the response middleware adds Symfony's redirect page).
pub async fn authorize(Params(key): Params<String>) -> laravel::Result<Response> {
    let location = format!(
        "https://www.dropbox.com/oauth2/authorize?client_id={key}&response_type=code&token_access_type=offline"
    );

    let mut response = StatusCode::FOUND.into_response();
    response
        .headers_mut()
        .insert(header::LOCATION, header::HeaderValue::from_bytes(location.as_bytes())?);

    Ok(response)
}
