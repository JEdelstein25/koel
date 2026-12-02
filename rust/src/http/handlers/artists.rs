//! `ArtistController` (index and show) and `FetchRandomArtistsController`. Editing an artist
//! (`PUT api/artists/{artist}`) stays in PHP for now.

use laravel::http::{Request, Response};
use laravel::prelude::*;
use serde_json::Value;

use super::{list_path, list_request, viewing};
use crate::http::errors::{model_not_found, route_model_not_found};
use crate::http::php_json;
use crate::http::resources;
use crate::models::{Artist, UlidKey, User};
use crate::repositories::artists;

/// `GET api/artists`: a page of 60 artists with an album, sorted by name unless asked otherwise.
pub async fn index(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let list = list_request(&request)?;
    let (viewer, context) = viewing(&user).await?;

    let page = artists::paginate(
        list.sort.as_deref().unwrap_or("name"),
        list.order.as_deref().unwrap_or("asc"),
        &list.strategy,
        list.favorites_only,
        &viewer,
    )
    .await?
    .map(|row| resources::artist(&row, &context));

    Ok(php_json(&resources::paginated(
        page,
        &list_path(&request),
        resources::ARTIST_CASTS,
    )))
}

/// `GET api/artists/{artist}`: the artist with the user's context, 404 when they may not see it.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    Params(artist_id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(artist) = Artist::find(UlidKey::new(artist_id.clone())).await? else {
        return route_model_not_found(&request, "Artist", &artist_id);
    };
    let (viewer, context) = viewing(&user).await?;
    let Some(row) = artists::find_one(artist.id.as_str(), &viewer).await? else {
        return model_not_found(&request, "Artist", artist.id.as_str());
    };

    Ok(php_json(&resources::artist(&row, &context)))
}

/// `GET api/artists/random`: 15 random artists.
pub async fn random(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    let (viewer, context) = viewing(&user).await?;
    let artists: Value = artists::get_random(15, &viewer)
        .await?
        .iter()
        .map(|row| resources::artist(row, &context))
        .collect();

    Ok(php_json(&artists))
}
