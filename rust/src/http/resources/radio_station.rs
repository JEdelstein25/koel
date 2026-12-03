//! `RadioStationResource`.

use serde_json::{Value, json};

use super::{image_url, serialize_date};
use crate::models::{RadioStation, User};
use crate::policies::RadioStationPolicy;
use crate::queries::InUserContext;

/// `RadioStationResource` for `user`: the station, the favorite status its query read, and what
/// `user` may do with it.
pub async fn radio_station(station: &InUserContext<RadioStation>, user: &User) -> laravel::Result<Value> {
    Ok(json!({
        "type": "radio-stations",
        "name": station.name,
        "id": station.id.as_str(),
        "url": station.url,
        "homepage_url": station.homepage_url,
        "logo": image_url(station.logo.as_deref()),
        "description": station.description,
        "is_public": station.is_public,
        "created_at": serialize_date(station.created),
        "favorite": station.favorite,
        "permissions": {
            "edit": RadioStationPolicy::edit(user, station).await?,
            "delete": RadioStationPolicy::delete(user, station).await?,
        },
    }))
}
