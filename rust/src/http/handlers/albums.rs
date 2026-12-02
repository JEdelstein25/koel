//! `AlbumController` (index and show), `FetchRandomAlbumsController` and `ArtistAlbumController`.
//! Editing an album (`PUT api/albums/{album}`) stays in PHP for now.

use laravel::http::{Request, Response};
use laravel::prelude::*;
use serde_json::Value;

use super::{list_path, list_request, viewing};
use crate::http::errors::{model_not_found, route_model_not_found};
use crate::http::php_json;
use crate::http::resources::{self, ResourceContext, load_album_relations};
use crate::models::{Album, Artist, UlidKey, User};
use crate::queries::InUserContext;
use crate::repositories::albums;

/// `GET api/albums`: a page of 60 albums, sorted by name unless asked otherwise.
pub async fn index(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let list = list_request(&request)?;
    let (viewer, context) = viewing(&user).await?;

    let page = albums::paginate(
        list.sort.as_deref().unwrap_or("name"),
        list.order.as_deref().unwrap_or("asc"),
        &list.strategy,
        list.favorites_only,
        &viewer,
    )
    .await?
    .try_map_items(load_album_relations)
    .await?
    .map(|row| resources::album(&row, &context));

    Ok(php_json(&resources::paginated(
        page,
        &list_path(&request),
        resources::ALBUM_CASTS,
    )))
}

/// `GET api/albums/{album}`: the album with the user's context, 404 when they may not see it.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    Params(album_id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(album) = Album::find(UlidKey::new(album_id.clone())).await? else {
        return route_model_not_found(&request, "Album", &album_id);
    };
    let (viewer, context) = viewing(&user).await?;
    let Some(row) = albums::find_one(album.id.as_str(), &viewer).await? else {
        return model_not_found(&request, "Album", album.id.as_str());
    };

    let rows = load_album_relations(vec![row]).await?;
    Ok(php_json(&resources::album(&rows[0], &context)))
}

/// `GET api/albums/random`: 15 random albums.
pub async fn random(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    let (viewer, context) = viewing(&user).await?;

    Ok(php_json(
        &collection(albums::get_random(15, &viewer).await?, &context).await?,
    ))
}

/// `GET api/artists/{artist}/albums`: the artist's albums and the albums they appear on.
pub async fn of_artist(
    Authenticated(user): Authenticated<User>,
    Params(artist_id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(artist) = Artist::find(UlidKey::new(artist_id.clone())).await? else {
        return route_model_not_found(&request, "Artist", &artist_id);
    };
    let (viewer, context) = viewing(&user).await?;

    Ok(php_json(
        &collection(albums::get_by_artist(artist.id.as_str(), &viewer).await?, &context).await?,
    ))
}

async fn collection(rows: Vec<InUserContext<Album>>, context: &ResourceContext) -> laravel::Result<Value> {
    Ok(load_album_relations(rows)
        .await?
        .iter()
        .map(|row| resources::album(row, context))
        .collect())
}
