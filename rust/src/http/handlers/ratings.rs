//! `RateSongController`, `RateAlbumController` and `RateArtistController`: the user's rating of a
//! song, album or artist, answered with the entity as the user now sees it.
//!
//! PHP binds the route's model (404), then validates `RateRequest` (422), then authorizes `access`
//! (403), so the handlers take the request and do the same in that order.

use super::podcasts::refuse_unless_enabled;
use super::viewing;
use laravel::http::{Request, Response};
use laravel::prelude::*;
use laravel::validation::InvalidInput;
use serde_json::Value;

use crate::helpers::php;
use crate::http::errors::route_model_not_found;
use crate::http::resources::{self, ResourceContext};
use crate::models::{Album, Artist, Podcast, Song, UlidKey, User, UuidKey};
use crate::policies::{AlbumPolicy, ArtistPolicy, PodcastPolicy, SongPolicy};
use crate::queries::Viewer;
use crate::repositories::{albums, artists, podcasts, songs};
use crate::services::{license, rating_service};

/// `RateRequest`, whose rules [`rating`] checks the way PHP does: `required`, then
/// `Rule::numeric()->integer()->min(0)->max(5)`, every failure reported. Laravel Rust's typed
/// fields stop at the first failure and size text differently.
#[laravel::input]
#[validate(authenticated)]
pub struct Rate {
    rating: Option<Value>,
}

/// The rating `RateRequest` accepts, or its 422 with koel's messages.
async fn rating(request: &Request) -> laravel::Result<i64> {
    let input: Rate = request.validate().await?;
    let mut errors = InvalidInput::new();

    let value = match input.rating {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(Value::Array(items)) if items.is_empty() => None,
        Some(value) => Some(value),
    };
    let Some(value) = value else {
        errors.add("rating", "The rating field is required.");
        return Err(errors.into());
    };

    let number = php::numeric(&value);
    let integer = php::filter_int(&value);
    if number.is_none() {
        errors.add("rating", "The rating must be a number.");
    }
    if integer.is_none() {
        errors.add("rating", "The rating must be an integer.");
    }
    // Laravel's `getSize`: the number when it's numeric, else an array's count or the text's
    // length (only a negative number is below `min:0`). The `numeric` rule words the message as
    // for a number either way.
    let size = match (&value, number) {
        (_, Some(number)) => number,
        (Value::Array(items), None) => items.len() as f64,
        (Value::Object(fields), None) => fields.len() as f64,
        (Value::String(text), None) => text.chars().count() as f64,
        _ => 0.0,
    };
    let size_error = if size < 0.0 {
        Some("The rating must be at least 0.")
    } else if size > 5.0 {
        Some("The rating may not be greater than 5.")
    } else {
        None
    };
    if let Some(message) = size_error {
        errors.add("rating", message);
    }

    match integer {
        Some(rating) if errors.is_empty() => Ok(rating),
        _ => Err(errors.into()),
    }
}

/// `PUT api/songs/{song}/rating` (the song a UUID, see `app::http::proxy::php_unless_song_uuid`).
pub async fn song(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(song) = Song::find(UuidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "Song", &id);
    };
    let rating = rating(&request).await?;
    user.authorize(SongPolicy::access, &song).await?;

    rating_service::set_rating(&song, &user, rating).await?;

    let edition = license::edition().await?;
    let row = songs::get_one(&id, &Viewer::new(&user, edition).await?).await?;
    let context = ResourceContext::for_user(&user, edition).await?;
    Ok(crate::http::php_json(&resources::song(&row, &context)))
}

/// `PUT api/albums/{album}/rating`.
pub async fn album(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(album) = Album::find(UlidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "Album", &id);
    };
    let rating = rating(&request).await?;
    user.authorize(AlbumPolicy::access, &album).await?;

    rating_service::set_rating(&album, &user, rating).await?;

    let edition = license::edition().await?;
    let row = albums::get_one(&id, &Viewer::new(&user, edition).await?).await?;
    let [row] = resources::load_album_relations(vec![row])
        .await?
        .try_into()
        .expect("one album in, one out");
    let context = ResourceContext::for_user(&user, edition).await?;
    Ok(crate::http::php_json(&resources::album(&row, &context)))
}

/// `PUT api/artists/{artist}/rating`.
pub async fn artist(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(artist) = Artist::find(UlidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "Artist", &id);
    };
    let rating = rating(&request).await?;
    user.authorize(ArtistPolicy::access, &artist).await?;

    rating_service::set_rating(&artist, &user, rating).await?;

    let edition = license::edition().await?;
    let row = artists::get_one(&id, &Viewer::new(&user, edition).await?).await?;
    let context = ResourceContext::for_user(&user, edition).await?;
    Ok(crate::http::php_json(&resources::artist(&row, &context)))
}

/// `PUT api/podcasts/{podcast}/rating` (the podcast a UUID, see
/// `app::http::proxy::php_unless_podcast_uuid`): behind `podcasts.enabled`, which runs after the
/// podcast's binding as PHP's middleware order does.
pub async fn podcast(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(podcast) = Podcast::find(UuidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "Podcast", &id);
    };
    if let Some(refused) = refuse_unless_enabled(&request) {
        return refused;
    }
    let rating = rating(&request).await?;
    // Only subscribers rate; admins answer as every other user does.
    user.authorize(PodcastPolicy::access, &podcast).await?;

    rating_service::set_rating(&podcast, &user, rating).await?;

    let (viewer, _) = viewing(&user).await?;
    let row = podcasts::get_one(&id, &viewer).await?;
    // PHP's resource reads the pivot from `subscribers->sole()`; `access` authorized a subscriber,
    // so the user's subscription is there.
    let subscription = row
        .subscription
        .as_ref()
        .expect("the authorized subscriber's subscription");

    Ok(crate::http::php_json(&resources::podcast(&row.podcast, subscription)))
}
