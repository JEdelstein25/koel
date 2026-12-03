//! `StreamRadioController`: `GET radio/stream/{radioStation}`, behind `audio.auth`, the ICY
//! proxy of [`radio_stream`](crate::services::radio_stream).

use laravel::http::{Request, Response};
use laravel::prelude::*;

use super::radio_stations::refuse_unless_radio_enabled;
use crate::http::errors::route_model_not_found;
use crate::models::{RadioStation, UlidKey, User};
use crate::policies::RadioStationPolicy;
use crate::services::radio_stream;

/// PHP binds the station (404), then `radio.enabled` (404) runs, then the policy (403), so the
/// handler does too.
pub async fn stream(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(station) = RadioStation::find(UlidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "RadioStation", &id);
    };
    if let Some(disabled) = refuse_unless_radio_enabled(&request)? {
        return Ok(disabled);
    }
    user.authorize(RadioStationPolicy::access, &station).await?;

    radio_stream::stream(&station).await
}
