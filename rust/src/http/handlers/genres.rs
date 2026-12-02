//! `GenreController`, `PaginateSongsByGenreController` and `FetchSongsToQueueByGenreController`.
//!
//! The `no-genre` segment stands for the songs without a genre, as PHP's `genre` route binding
//! reads it.

use laravel::db::col;
use laravel::http::{Request, Response};
use laravel::prelude::*;
use laravel::validation::InvalidInput;
use serde_json::Value;

use super::songs::sort_columns;
use super::{list_path, pagination_strategy, viewing};
use crate::http::errors::route_model_not_found;
use crate::http::resources::{self, load_song_relations};
use crate::http::{QueryParam, php_json, query_boolean, query_input, query_param};
use crate::models::{Genre, User};
use crate::queries::descending;
use crate::repositories::{genres, songs};
use crate::services::library_summary_service;

/// `GET api/genres`: every genre the user has songs in, after "No Genre" when they have songs
/// without one.
pub async fn index(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    let (viewer, _) = viewing(&user).await?;
    let summaries: Value = library_summary_service::get_genre_summaries(&viewer)
        .await?
        .iter()
        .map(resources::genre)
        .collect();

    Ok(php_json(&summaries))
}

/// `GET api/genres/{genre}`: the genre's song count and length for the user.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    Params(genre): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let genre = match bind(&genre).await? {
        Ok(genre) => genre,
        Err(()) => return route_model_not_found(&request, "Genre", ""),
    };
    let (viewer, _) = viewing(&user).await?;

    let summary = match &genre {
        Some(genre) => genres::get_summary_for_genre(genre, &viewer).await?,
        None => genres::get_summary_for_no_genre(&viewer).await?,
    };

    Ok(php_json(&resources::genre(&summary)))
}

/// `GET api/genres/{genre}/songs`: a page of 50 of the genre's songs, by title unless asked
/// otherwise (`sort` may name several columns, comma-separated).
pub async fn songs(
    Authenticated(user): Authenticated<User>,
    Params(genre): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let genre = match bind(&genre).await? {
        Ok(genre) => genre,
        Err(()) => return route_model_not_found(&request, "Genre", ""),
    };
    // PHP's request has no rules: a blank or falsy (`"0"`) `sort` or `order` means the default
    // (`?:`), `order` is checked in any case, and anything SongBuilder can't sort by fails with a
    // 500. Rust answers those with `CursorPaginatedListRequest`'s 422s (section #3's decision).
    let mut errors = InvalidInput::new();
    let sort = match query_param(&request, "sort") {
        QueryParam::Array => {
            errors.add("sort", "The sort field must be a string.");
            None
        }
        QueryParam::Text(sort) if sort != "0" => Some(sort),
        _ => Some("songs.title_sort".to_owned()),
    };
    let columns = sort.as_deref().and_then(sort_columns);
    if sort.is_some() && columns.is_none() {
        errors.add("sort", "The selected sort is invalid.");
    }
    let order = match query_param(&request, "order") {
        QueryParam::Text(order) if order != "0" => order,
        QueryParam::Array => String::new(),
        _ => "asc".to_owned(),
    };
    if descending(&order).is_err() {
        errors.add("order", "The selected order is invalid.");
    }
    if query_param(&request, "cursor") == QueryParam::Array {
        errors.add("cursor", "The cursor field must be a string.");
    }
    let Some(columns) = columns.filter(|_| errors.is_empty()) else {
        return Err(errors.into());
    };

    let (viewer, context) = viewing(&user).await?;
    let page = songs::paginate_by_genre(
        genre.as_ref().map(|genre| genre.id),
        &columns,
        &order,
        &pagination_strategy(&request),
        &viewer,
    )
    .await?
    .try_map_items(|rows| load_song_relations(rows, viewer.edition))
    .await?
    .map(|row| resources::song(&row, &context));

    Ok(php_json(&resources::paginated(
        page,
        &list_path(&request),
        resources::SONG_CASTS,
    )))
}

/// `GET api/genres/{genre}/songs/queue?limit=&random=`: up to `limit` of the genre's songs, by
/// title or random.
pub async fn queue(
    Authenticated(user): Authenticated<User>,
    Params(genre): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let genre = match bind(&genre).await? {
        Ok(genre) => genre,
        Err(()) => return route_model_not_found(&request, "Genre", ""),
    };
    // PHP passes `limit` unvalidated to an `int` parameter, which fails (a 500) on anything but
    // an integer.
    let limit: u64 = query_input(&request, "limit")
        .and_then(|limit| limit.parse().ok())
        .ok_or_else(|| laravel::Error::msg("`limit` must be an integer"))?;
    let (viewer, context) = viewing(&user).await?;

    let rows = songs::get_by_genre(
        genre.as_ref().map(|genre| genre.id),
        limit,
        query_boolean(&request, "random"),
        &viewer,
        0,
    )
    .await?;
    let songs: Value = load_song_relations(rows, viewer.edition)
        .await?
        .iter()
        .map(|row| resources::song(row, &context))
        .collect();

    Ok(php_json(&songs))
}

/// PHP's `genre` route binding: `None` for `no-genre`, the genre with that public id, or
/// `Err` (a 404) when there's none.
async fn bind(public_id: &str) -> laravel::Result<Result<Option<Genre>, ()>> {
    if public_id == Genre::NO_GENRE_PUBLIC_ID {
        return Ok(Ok(None));
    }

    Ok(Genre::query()
        .filter(col("public_id").eq(public_id))
        .first()
        .await?
        .map(Some)
        .ok_or(()))
}
