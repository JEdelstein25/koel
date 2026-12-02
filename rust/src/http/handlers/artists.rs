//! `ArtistController` and `FetchRandomArtistsController`.

use laravel::http::{Request, Response, StatusCode};
use laravel::prelude::*;
use laravel::validation::{Sometimes, invalid};
use serde_json::{Value, json};

use super::{list_path, list_request, viewing};
use crate::http::errors::{model_not_found, route_model_not_found};
use crate::http::php_json;
use crate::http::resources;
use crate::models::{Artist, UlidKey, User};
use crate::policies::ArtistPolicy;
use crate::repositories::artists;
use crate::rules::{Boolean, IsString, ValidImageData};
use crate::services::album_service::NameConflict;
use crate::services::artist_service::{self, ArtistUpdateData, NAME_CONFLICT};
use crate::services::license;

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

/// `ArtistUpdateRequest`.
#[laravel::input]
#[validate(authenticated)]
pub struct UpdateArtist {
    #[validate(IsString, required)]
    name: Option<Value>,
    #[validate(ValidImageData)]
    image: Sometimes<Option<String>>,
    #[validate(max_length(16_000))]
    description: Sometimes<Option<String>>,
    #[validate(Boolean)]
    merge: Option<Value>,
}

/// `PUT api/artists/{artist}`: renames the artist and sets its image and description, then
/// answers with the artist as stored, outside the user's context (no favorite, rating or album
/// cover), as PHP renders it. Another artist with the name in any case (the owner's, in Plus) is a
/// conflict: `422` when the user may not merge the two, `409` without `merge`, and with it the
/// artist is merged into that one, which comes back in the user's context. As in PHP, an unknown
/// artist is a `404` before the body is validated, and the policy comes after it.
pub async fn update(
    Authenticated(user): Authenticated<User>,
    Params(artist_id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(mut artist) = Artist::find(UlidKey::new(artist_id.clone())).await? else {
        return route_model_not_found(&request, "Artist", &artist_id);
    };
    let input: UpdateArtist = request.validate().await?;
    user.authorize(ArtistPolicy::update, &artist).await?;

    let data = ArtistUpdateData {
        name: super::albums::text(input.name.as_ref()),
        image: input.image.present().map(|value| value.clone().unwrap_or_default()),
        description: input
            .description
            .present()
            .map(|value| value.clone().unwrap_or_default()),
    };
    let edition = license::edition().await?;
    let (viewer, context) = viewing(&user).await?;

    let NameConflict(existing) = match artist_service::update_artist(&mut artist, data, edition).await? {
        Ok(()) => return Ok(php_json(&resources::artist(&artist, &context))),
        Err(conflict) => conflict,
    };

    if !user.can(ArtistPolicy::merge, (&artist, &existing)).await? {
        invalid!(name => NAME_CONFLICT);
    }
    if !Boolean::truthy(input.merge.as_ref()) {
        let mut response = php_json(&json!({ "message": NAME_CONFLICT }));
        *response.status_mut() = StatusCode::CONFLICT;
        return Ok(response);
    }

    let kept = artist_service::merge_artists(artist, &existing).await?;
    let Some(row) = artists::find_one(kept.id.as_str(), &viewer).await? else {
        return model_not_found(&request, "Artist", kept.id.as_str());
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
