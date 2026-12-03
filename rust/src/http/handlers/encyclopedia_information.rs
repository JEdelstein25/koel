//! `FetchAlbumInformationController` and `FetchArtistInformationController`.

use laravel::http::{Request, Response};
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::http::errors::route_model_not_found;
use crate::http::php_json;
use crate::models::{Album, Artist, UlidKey, User};
use crate::policies::{AlbumPolicy, ArtistPolicy};
use crate::services::integrations::encyclopedia_service;

/// `GET api/albums/{album}/information`: the album's entry, or `{}` when there's none (an unknown
/// album or artist without a description), as Laravel's `JsonResponse` answers `null`.
pub async fn album(
    Authenticated(user): Authenticated<User>,
    Params(album_id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(mut album) = Album::find(UlidKey::new(album_id.clone())).await? else {
        return route_model_not_found(&request, "Album", &album_id);
    };
    user.authorize(AlbumPolicy::access, &album).await?;

    let info = encyclopedia_service::get_album_information(&mut album).await?;

    Ok(php_json(&or_empty_object(serde_json::to_value(info)?)))
}

/// `GET api/artists/{artist}/information`: the artist's entry, or `{}` when there's none (Unknown
/// or Various Artists without a description).
pub async fn artist(
    Authenticated(user): Authenticated<User>,
    Params(artist_id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(mut artist) = Artist::find(UlidKey::new(artist_id.clone())).await? else {
        return route_model_not_found(&request, "Artist", &artist_id);
    };
    user.authorize(ArtistPolicy::access, &artist).await?;

    let info = encyclopedia_service::get_artist_information(&mut artist).await?;

    Ok(php_json(&or_empty_object(serde_json::to_value(info)?)))
}

fn or_empty_object(value: Value) -> Value {
    if value.is_null() { json!({}) } else { value }
}
