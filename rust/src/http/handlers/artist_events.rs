//! `FetchArtistEventsController`: an artist's upcoming events from Ticketmaster (Plus only).

use laravel::http::{Request, Response};
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::http::errors::route_model_not_found;
use crate::http::middleware::refuse_unless_plus;
use crate::http::php_json;
use crate::models::{Artist, UlidKey, User};
use crate::policies::ArtistPolicy;
use crate::services::integrations::ticketmaster;

/// `GET api/artists/{artist}/events`: `{events, nearby}`. PHP binds the artist (404), then its
/// `#[RequiresPlus]` answers 404 on Community, then it authorizes `access` (403).
pub async fn index(
    Authenticated(user): Authenticated<User>,
    Params(artist_id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(artist) = Artist::find(UlidKey::new(artist_id.clone())).await? else {
        return route_model_not_found(&request, "Artist", &artist_id);
    };
    if let Some(refusal) = refuse_unless_plus(&request, 404).await? {
        return Ok(refusal);
    }
    user.authorize(ArtistPolicy::access, &artist).await?;

    // `$request->getClientIp()`, as PHP spells it: the IPinfo URL and the cache key use the text.
    let ip = crate::http::client_ip::php_client_ip(&request);
    let result = ticketmaster::search_events_for_artist(&artist, &ip).await?;
    let events: Value = result.events.iter().map(|event| event.resource()).collect();

    Ok(php_json(&json!({ "events": events, "nearby": result.nearby })))
}
