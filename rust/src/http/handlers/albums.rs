//! `AlbumController`, `FetchRandomAlbumsController` and `ArtistAlbumController`.

use laravel::http::{Request, Response, StatusCode};
use laravel::prelude::*;
use laravel::validation::{Sometimes, invalid};
use serde_json::{Value, json};

use super::{list_path, list_request, viewing};
use crate::http::errors::{model_not_found, route_model_not_found};
use crate::http::php_json;
use crate::http::resources::{self, ResourceContext, load_album_relations};
use crate::models::{Album, Artist, UlidKey, User};
use crate::policies::AlbumPolicy;
use crate::queries::InUserContext;
use crate::repositories::albums;
use crate::rules::{Boolean, Integer, IsString, Numeric, ValidImageData};
use crate::services::album_service::{self, AlbumUpdateData, NAME_CONFLICT, NameConflict};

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

/// `AlbumUpdateRequest`.
#[laravel::input]
#[validate(authenticated)]
pub struct UpdateAlbum {
    #[validate(IsString, required)]
    name: Option<Value>,
    #[validate(Numeric, Integer)]
    year: Option<Value>,
    #[validate(ValidImageData)]
    cover: Sometimes<Option<String>>,
    #[validate(max_length(16_000))]
    description: Sometimes<Option<String>>,
    #[validate(Boolean)]
    merge: Option<Value>,
}

/// `PUT api/albums/{album}`: renames the album and sets its year, cover and description, then
/// answers with the album as stored, outside the user's context (no favorite, length or rating),
/// as PHP renders it. Another album of the artist with the name in any case is a conflict: `422`
/// when the user may not merge the two, `409` without `merge`, and with it the album is merged
/// into that one, which comes back in the user's context. As in PHP, an unknown album is a `404`
/// before the body is validated, and the policy comes after it.
pub async fn update(
    Authenticated(user): Authenticated<User>,
    Params(album_id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(mut album) = Album::find(UlidKey::new(album_id.clone())).await? else {
        return route_model_not_found(&request, "Album", &album_id);
    };
    let input: UpdateAlbum = request.validate().await?;
    user.authorize(AlbumPolicy::update, &album).await?;

    let data = AlbumUpdateData {
        name: text(input.name.as_ref()),
        // `$this->year ?: null`; a year past `i32` can't be stored either way.
        year: whole_number(input.year.as_ref())
            .filter(|year| *year != 0)
            .and_then(|year| i32::try_from(year).ok()),
        cover: input.cover.present().map(|value| value.clone().unwrap_or_default()),
        description: input
            .description
            .present()
            .map(|value| value.clone().unwrap_or_default()),
    };
    let (viewer, context) = viewing(&user).await?;

    let NameConflict(existing) = match album_service::update_album(&mut album, data).await? {
        Ok(()) => {
            let mut albums = [album];
            albums.load(Album::artist).await?;
            return Ok(php_json(&resources::album(&albums[0], &context)));
        }
        Err(conflict) => conflict,
    };

    if !user.can(AlbumPolicy::merge, (&album, &existing)).await? {
        invalid!(name => NAME_CONFLICT);
    }
    if !Boolean::truthy(input.merge.as_ref()) {
        let mut response = php_json(&json!({ "message": NAME_CONFLICT }));
        *response.status_mut() = StatusCode::CONFLICT;
        return Ok(response);
    }

    let kept = album_service::merge_albums(album, &existing).await?;
    let Some(row) = albums::find_one(kept.id.as_str(), &viewer).await? else {
        return model_not_found(&request, "Album", kept.id.as_str());
    };
    let rows = load_album_relations(vec![row]).await?;

    Ok(php_json(&resources::album(&rows[0], &context)))
}

/// A validated text field's value.
pub(super) fn text(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// A field that passed `numeric` and `integer`, as PHP passes it to an `int` parameter.
fn whole_number(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(number) => number.as_i64().or_else(|| number.as_f64().map(|float| float as i64)),
        Value::String(text) => text.trim().parse().ok(),
        Value::Bool(true) => Some(1),
        _ => None,
    }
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
