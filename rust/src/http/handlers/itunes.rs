//! Port of `App\Http\Controllers\ViewSongOnITunesController`: `GET itunes/song/{album}`, which the
//! frontend opens in a new tab with `?q=<song title>&api_token=<token>` and which redirects to the
//! song's iTunes Store page.

use laravel::http::{Redirect, Request, Response};
use laravel::prelude::*;
use laravel::validation::InvalidInput;

use crate::http::errors::{expects_json, not_found_page, unauthorized_page};
use crate::http::query_input;
use crate::models::{Album, UlidKey};
use crate::services::integrations::itunes;
use crate::services::token_manager;

pub async fn view_song(Params(album_id): Params<String>, request: Request) -> laravel::Result<Response> {
    // Route model binding, before the form request validates...
    let Some(album) = Album::find(UlidKey::new(album_id.clone())).await? else {
        return not_found(
            &request,
            &format!("No query results for model [App\\Models\\Album] {album_id}"),
        );
    };

    // `ViewSongOnITunesRequest`: both are required, after TrimStrings and
    // ConvertEmptyStringsToNull...
    let (q, api_token) = (query_input(&request, "q"), query_input(&request, "api_token"));
    let (Some(q), Some(api_token)) = (q.clone(), api_token.clone()) else {
        if expects_json(&request) {
            let mut errors = InvalidInput::new();
            for (field, value) in [("q", &q), ("api_token", &api_token)] {
                if value.is_none() {
                    errors.add(field, format!("The {} field is required.", field.replace('_', " ")));
                }
            }
            return Err(errors.into());
        }
        // A browser goes back where it came from, with the errors in a session it doesn't have...
        return Ok(Response::new(Redirect::to(previous_url(&request))));
    };

    // The token in the query must be someone's, whichever token authenticated the request.
    if token_manager::user_from_plain_text_token(&api_token).await?.is_none() {
        return if expects_json(&request) {
            Err(laravel::abort(401))
        } else {
            Ok(unauthorized_page())
        };
    }

    match itunes::get_track_url(&q, &album).await {
        Some(url) => Ok(Response::new(Redirect::to(url))),
        None => not_found(&request, "Koel can't find such a song on iTunes Store."),
    }
}

fn not_found(request: &Request, message: &str) -> laravel::Result<Response> {
    if expects_json(request) {
        Err(laravel::abort_with(404, message.to_owned()))
    } else {
        Ok(not_found_page(message))
    }
}

/// `url()->previous()` without a session: the `Referer`, or the app's root URL.
pub(crate) fn previous_url(request: &Request) -> String {
    match request.header("referer").filter(|referer| !referer.is_empty()) {
        Some(referer) if referer.contains("://") || referer.starts_with("//") => referer.to_owned(),
        Some(referer) => crate::http::url(&format!("/{}", referer.trim_start_matches('/'))),
        None => crate::http::url("/"),
    }
}
