//! `FavoriteController`, the deprecated `ToggleLikeSongController`, `LikeMultipleSongsController`
//! and `UnlikeMultipleSongsController`, `MoveFavoriteSongsController` and
//! `FetchFavoriteSongsController`.
//!
//! PHP validates the form request (422), then loads the entities (`findOrFail`'s 404), then
//! authorizes `access` on each (403). The form requests' rules are checked here the way Laravel's
//! validator runs them: every rule of an attribute in order, rules other than `required` skipped
//! for a missing or blank value, and the attribute's checks stopped once `required` fails.

use laravel::db::{self, col};
use laravel::http::{NoContent, Request, Response, StatusCode};
use laravel::prelude::*;
use laravel::validation::{InvalidInput, Sometimes};
use serde_json::{Value, json};

use crate::enums::Placement;
use crate::http::errors::model_not_found;
use crate::http::handlers::hidden_songs::{self, children, php_text};
use crate::http::handlers::viewing;
use crate::http::php_json;
use crate::http::resources::{self, load_song_relations};
use crate::models::{
    Album, Artist, Favorite, Favoriteable, FavoriteableType, Podcast, RadioStation, Song, UlidKey, User, UuidKey,
};
use crate::policies::{AlbumPolicy, ArtistPolicy, PodcastPolicy, RadioStationPolicy, SongPolicy};
use crate::repositories::songs;
use crate::services::favorite_service;

/// The fields of `ToggleFavoriteRequest`, `StoreFavoritesRequest` and `DestroyFavoritesRequest`.
#[laravel::input]
#[validate(authenticated)]
pub struct FavoriteInput {
    #[serde(rename = "type")]
    kind: Sometimes<Option<Value>>,
    id: Sometimes<Option<Value>>,
    ids: Sometimes<Option<Value>>,
}

/// The fields of `ToggleLikeSongRequest`, `InteractWithMultipleSongsRequest` and
/// `MoveFavoriteSongsRequest`.
#[laravel::input]
#[validate(authenticated)]
pub struct SongsInput {
    song: Sometimes<Option<Value>>,
    songs: Sometimes<Option<Value>>,
    target: Sometimes<Option<Value>>,
    placement: Sometimes<Option<Value>>,
}

/// A field as Laravel's rules see it: `None` when the request leaves it out, `Value::Null` when
/// it sends `null` (or blank text, which the input middleware turns into `null`).
fn given(field: &Sometimes<Option<Value>>) -> Option<&Value> {
    match field {
        Sometimes::Missing => None,
        Sometimes::Present(value) => Some(value.as_ref().unwrap_or(&Value::Null)),
    }
}

const FAVORITEABLE_TYPES: [&str; 5] = ["playable", "album", "artist", "podcast", "radio-station"];

/// `POST api/favorites/toggle`: the new favorite (201), or 204 when it removed one.
pub async fn toggle(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let input: FavoriteInput = request.validate().await?;
    let mut rules = Rules::default();
    let kind = rules.favoriteable_type(given(&input.kind));
    rules.check("id", given(&input.id), &[Rule::Required, Rule::String]);
    rules.finish()?;
    let (kind, id) = (kind.expect("validated"), text(given(&input.id)));

    let Some(entity) = find(kind, &id).await? else {
        return model_not_found(&request, model_name(kind), &id);
    };
    entity.authorize(&user).await?;

    toggled(favorite_service::toggle_favorite(entity.favoriteable(), &user).await?)
}

/// `POST api/favorites`.
pub async fn store(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<NoContent> {
    let entities = entities_to_favorite(&user, &request).await?;
    favorite_service::batch_favorite(&favoriteables(&entities), &user).await?;

    Ok(NoContent)
}

/// `DELETE api/favorites`.
pub async fn destroy(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<NoContent> {
    let entities = entities_to_favorite(&user, &request).await?;
    favorite_service::batch_undo_favorite(&favoriteables(&entities), &user).await?;

    Ok(NoContent)
}

/// `POST api/interaction/like` (deprecated): toggles a song like `favorites/toggle`.
pub async fn toggle_like(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let input: SongsInput = request.validate().await?;
    let mut rules = Rules::default();
    let song = given(&input.song);
    let exists = match song {
        Some(value) if !is_empty(value) => exists_value(value, db::table("songs"), "id").await?,
        _ => None,
    };
    rules.check("song", song, &[Rule::Required, Rule::Exists(exists.is_some())]);
    rules.finish()?;
    let (song, ids) = (song.expect("validated"), exists.expect("validated"));

    // `findOrFail` of an array: the songs when it finds one per distinct item, which
    // `toggleFavorite` then refuses (a 500), else a 404 naming the items it didn't find.
    if let Some(items) = children(song) {
        let found: Vec<String> = Song::query()
            .filter(col("id").is_in(ids))
            .pluck(Song::id)
            .await?
            .into_iter()
            .map(|id| id.to_string())
            .collect();
        let distinct = items
            .iter()
            .map(|item| php_text(item))
            .collect::<std::collections::BTreeSet<_>>();
        if found.len() == distinct.len() || items.iter().any(|item| children(item).is_some()) {
            return Err(laravel::Error::msg(
                "toggleFavorite() takes one model, given a collection",
            ));
        }
        let missing: Vec<String> = items
            .iter()
            .map(|item| php_text(item))
            .filter(|id| !found.contains(id))
            .collect();
        return model_not_found(&request, "Song", &missing.join(", "));
    }
    // `findOrFail` of a scalar compares it with the string key as text.
    let id = php_text(song);

    let Some(song) = Song::find(UuidKey::new(id.clone())).await? else {
        return model_not_found(&request, "Song", &id);
    };
    user.authorize(SongPolicy::access, &song).await?;

    toggled(favorite_service::toggle_favorite(&song, &user).await?)
}

/// `POST api/interaction/batch/like`.
pub async fn like_many(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<NoContent> {
    let songs = songs_to_like(&user, &request).await?;
    favorite_service::batch_favorite(&favoriteables(&songs), &user).await?;

    Ok(NoContent)
}

/// `POST api/interaction/batch/unlike`.
pub async fn unlike_many(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<NoContent> {
    let songs = songs_to_like(&user, &request).await?;
    favorite_service::batch_undo_favorite(&favoriteables(&songs), &user).await?;

    Ok(NoContent)
}

/// `POST api/favorites/move`.
pub async fn move_songs(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<NoContent> {
    let input: SongsInput = request.validate().await?;
    let mut rules = Rules::default();
    // `Rule::notIn($this->input('songs'))` casts each item to text when the rules are parsed,
    // which fails (a 500) on an item that is a list.
    if items(given(&input.songs))
        .iter()
        .any(|(_, item)| children(item).is_some())
    {
        return Err(laravel::Error::msg("Array to string conversion"));
    }

    // `songs.*` and `target` must be the user's favorite songs; `target` not one of `songs`.
    let favorites = || {
        db::table("favorites")
            .filter(col("user_id").eq(user.id))
            .filter(col("favoriteable_type").eq(FavoriteableType::Playable))
    };

    rules.check("songs", given(&input.songs), &[Rule::Required, Rule::Array]);
    for (key, item) in items(given(&input.songs)) {
        let exists = !is_blank(item) && exists_value(item, favorites(), "favoriteable_id").await?.is_some();
        rules.check(&format!("songs.{key}"), Some(item), &[Rule::Exists(exists)]);
    }
    let target_rules = match given(&input.target) {
        Some(target) if !is_blank(target) => {
            let excluded = match given(&input.songs) {
                Some(Value::Array(songs)) => songs.iter().map(php_text).collect(),
                Some(Value::Object(songs)) => songs.values().map(php_text).collect(),
                None => Vec::new(),
                Some(song) => vec![php_text(song)],
            };
            let not_in = matches!(target, Value::Array(_) | Value::Object(_)) || !excluded.contains(&php_text(target));
            [
                Rule::Required,
                Rule::Exists(exists_value(target, favorites(), "favoriteable_id").await?.is_some()),
                Rule::NotIn(not_in),
            ]
        }
        _ => [Rule::Required, Rule::Exists(false), Rule::NotIn(true)],
    };
    rules.check("target", given(&input.target), &target_rules);
    let placement = rules.enumeration("placement", given(&input.placement), &["before", "after"]);
    rules.finish()?;
    // PHP's `moveFavorites` takes the target as a string, refusing an array (a 500).
    if let Some(target @ (Value::Array(_) | Value::Object(_))) = given(&input.target) {
        return Err(laravel::Error::msg(format!(
            "moveFavorites() takes the target as a string, given {target}"
        )));
    }

    // Each item bound as PHP binds it: an integer stays an integer.
    let songs: Vec<&Value> = items(given(&input.songs)).into_iter().map(|(_, item)| item).collect();
    let moving = hidden_songs::bindings(&songs)?;
    favorite_service::move_favorites(
        &user,
        &moving,
        &php_text(given(&input.target).expect("validated")),
        Placement::from_value(placement.expect("validated")).expect("validated"),
    )
    .await?;

    Ok(NoContent)
}

/// `GET api/songs/favorites` and the deprecated `GET api/songs/favorite`: the user's favorite
/// songs and episodes, in the user's order.
pub async fn songs(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    let (viewer, context) = viewing(&user).await?;
    let rows = songs::get_favorites(&viewer, None).await?;
    let songs: Value = load_song_relations(rows, viewer.edition)
        .await?
        .iter()
        .map(|row| resources::song(row, &context))
        .collect();

    Ok(php_json(&songs))
}

/// `FavoriteResource`, created (201), or 204.
fn toggled(favorite: Option<Favorite>) -> laravel::Result<Response> {
    let Some(favorite) = favorite else {
        return Ok(NoContent.into_response());
    };
    let mut response = php_json(&json!({
        "type": "favorites",
        "favoriteable_type": favorite.favoriteable_type,
        "favoriteable_id": favorite.favoriteable_id,
        "user_id": favorite.user_id,
        "created_at": resources::serialize_date(Some(favorite.created)),
    }));
    *response.status_mut() = StatusCode::CREATED;

    Ok(response)
}

/// A favoriteable model of any type, as `Relation::getMorphedModel($type)` loads it.
enum Entity {
    Song(Box<Song>),
    Album(Album),
    Artist(Artist),
    Podcast(Podcast),
    RadioStation(RadioStation),
}

impl Entity {
    fn favoriteable(&self) -> &dyn Favoriteable {
        match self {
            Self::Song(song) => song.as_ref(),
            Self::Album(album) => album,
            Self::Artist(artist) => artist,
            Self::Podcast(podcast) => podcast,
            Self::RadioStation(station) => station,
        }
    }

    /// `$this->authorize('access', $entity)`.
    async fn authorize(&self, user: &User) -> laravel::Result<()> {
        match self {
            Self::Song(song) => user.authorize(SongPolicy::access, song.as_ref()).await,
            Self::Album(album) => user.authorize(AlbumPolicy::access, album).await,
            Self::Artist(artist) => user.authorize(ArtistPolicy::access, artist).await,
            Self::Podcast(podcast) => user.authorize(PodcastPolicy::access, podcast).await,
            Self::RadioStation(station) => user.authorize(RadioStationPolicy::access, station).await,
        }
    }
}

fn model_name(kind: FavoriteableType) -> &'static str {
    match kind {
        FavoriteableType::Playable => "Song",
        FavoriteableType::Album => "Album",
        FavoriteableType::Artist => "Artist",
        FavoriteableType::Podcast => "Podcast",
        FavoriteableType::RadioStation => "RadioStation",
    }
}

fn favoriteable_type(value: &str) -> Option<FavoriteableType> {
    Some(match value {
        "playable" => FavoriteableType::Playable,
        "album" => FavoriteableType::Album,
        "artist" => FavoriteableType::Artist,
        "podcast" => FavoriteableType::Podcast,
        "radio-station" => FavoriteableType::RadioStation,
        _ => return None,
    })
}

/// `$modelType::find($id)`.
async fn find(kind: FavoriteableType, id: &str) -> laravel::Result<Option<Entity>> {
    let id = id.to_owned();
    Ok(match kind {
        FavoriteableType::Playable => Song::find(UuidKey::new(id))
            .await?
            .map(|song| Entity::Song(Box::new(song))),
        FavoriteableType::Album => Album::find(UlidKey::new(id)).await?.map(Entity::Album),
        FavoriteableType::Artist => Artist::find(UlidKey::new(id)).await?.map(Entity::Artist),
        FavoriteableType::Podcast => Podcast::find(UuidKey::new(id)).await?.map(Entity::Podcast),
        FavoriteableType::RadioStation => RadioStation::find(UlidKey::new(id)).await?.map(Entity::RadioStation),
    })
}

/// `$modelType::query()->whereIn('id', $ids)->get()`, in the order the database returns them.
async fn find_many(kind: FavoriteableType, ids: &[String]) -> laravel::Result<Vec<Entity>> {
    let ids = col("id").is_in(ids);
    Ok(match kind {
        FavoriteableType::Playable => Song::query()
            .filter(ids)
            .get()
            .await?
            .into_iter()
            .map(|song| Entity::Song(Box::new(song)))
            .collect(),
        FavoriteableType::Album => Album::query()
            .filter(ids)
            .get()
            .await?
            .into_iter()
            .map(Entity::Album)
            .collect(),
        FavoriteableType::Artist => Artist::query()
            .filter(ids)
            .get()
            .await?
            .into_iter()
            .map(Entity::Artist)
            .collect(),
        FavoriteableType::Podcast => Podcast::query()
            .filter(ids)
            .get()
            .await?
            .into_iter()
            .map(Entity::Podcast)
            .collect(),
        FavoriteableType::RadioStation => RadioStation::query()
            .filter(ids)
            .get()
            .await?
            .into_iter()
            .map(Entity::RadioStation)
            .collect(),
    })
}

/// `StoreFavoritesRequest` and `DestroyFavoritesRequest`, then the entities, each authorized.
async fn entities_to_favorite(user: &User, request: &Request) -> laravel::Result<Vec<Entity>> {
    let input: FavoriteInput = request.validate().await?;
    let mut rules = Rules::default();
    let kind = rules.favoriteable_type(given(&input.kind));
    rules.check("ids", given(&input.ids), &[Rule::Required, Rule::Array]);
    for (key, item) in items(given(&input.ids)) {
        rules.check(&format!("ids.{key}"), Some(item), &[Rule::String]);
    }
    rules.finish()?;

    let ids: Vec<String> = items(given(&input.ids))
        .into_iter()
        .map(|(_, id)| php_text(id))
        .collect();
    let entities = find_many(kind.expect("validated"), &ids).await?;
    for entity in &entities {
        entity.authorize(user).await?;
    }

    Ok(entities)
}

/// `InteractWithMultipleSongsRequest`, then the songs (`Song::findMany`), each authorized.
async fn songs_to_like(user: &User, request: &Request) -> laravel::Result<Vec<Song>> {
    // The same rules as `ChangeSongsHiddenStatusRequest`, then `Song::findMany`.
    let ids = hidden_songs::song_ids(request).await?;
    let songs = songs::get_many_regardless_of_access(ids).await?;
    for song in &songs {
        user.authorize(SongPolicy::access, song).await?;
    }

    Ok(songs)
}

/// `exists` of a value: a list or object item by item, a scalar bound as PHP binds it
/// ([`hidden_songs::exists`]). The bound ids when found.
async fn exists_value(
    value: &Value,
    query: db::Builder,
    column: &str,
) -> laravel::Result<Option<Vec<db::Value<'static>>>> {
    let items = children(value).unwrap_or_else(|| vec![value]);
    hidden_songs::exists(&items, query, column).await
}

fn favoriteables<T: AsFavoriteable>(entities: &[T]) -> Vec<&dyn Favoriteable> {
    entities.iter().map(AsFavoriteable::as_favoriteable).collect()
}

trait AsFavoriteable {
    fn as_favoriteable(&self) -> &dyn Favoriteable;
}

impl AsFavoriteable for Entity {
    fn as_favoriteable(&self) -> &dyn Favoriteable {
        self.favoriteable()
    }
}

impl AsFavoriteable for Song {
    fn as_favoriteable(&self) -> &dyn Favoriteable {
        self
    }
}

/// A rule of koel's form requests.
enum Rule {
    Required,
    String,
    Array,
    /// `Rule::enum` or `new Enum`: whether the value is one of the cases.
    Enum(bool),
    /// `Rule::exists`: whether the value is found.
    Exists(bool),
    /// `Rule::notIn`: whether the value is outside the list.
    NotIn(bool),
}

#[derive(Default)]
struct Rules {
    errors: InvalidInput,
}

impl Rules {
    /// Runs `rules` on the attribute as Laravel's validator does, adding each distinct failure.
    fn check(&mut self, attribute: &str, value: Option<&Value>, rules: &[Rule]) {
        let blank = value.is_none_or(is_blank);
        let mut messages: Vec<String> = Vec::new();
        let name = attribute.replace('_', " ");

        for rule in rules {
            let implicit = matches!(rule, Rule::Required);
            if blank && !implicit {
                continue;
            }
            // `exists` and `unique` run only while the attribute has no error.
            if matches!(rule, Rule::Exists(_)) && !messages.is_empty() {
                continue;
            }
            let message = match rule {
                Rule::Required if value.is_none_or(is_empty) => format!("The {name} field is required."),
                Rule::String if !matches!(value, Some(Value::String(_))) => format!("The {name} must be a string."),
                Rule::Array if !matches!(value, Some(Value::Array(_) | Value::Object(_))) => {
                    format!("The {name} must be an array.")
                }
                Rule::Enum(false) | Rule::Exists(false) | Rule::NotIn(false) => {
                    format!("The selected {name} is invalid.")
                }
                _ => continue,
            };
            if !messages.contains(&message) {
                self.errors.add(attribute, message.clone());
                messages.push(message);
            }
            if implicit {
                break;
            }
        }
    }

    /// `ValidatesFavoriteableType`: `string`, `required`, `Rule::enum(FavoriteableType::class)`.
    fn favoriteable_type(&mut self, value: Option<&Value>) -> Option<FavoriteableType> {
        self.enumeration("type", value, &FAVORITEABLE_TYPES)
            .and_then(favoriteable_type)
    }

    /// `string` (for `type` only), `required` and an enum of `cases`.
    fn enumeration<'a>(&mut self, attribute: &str, value: Option<&'a Value>, cases: &[&str]) -> Option<&'a str> {
        let case = match value {
            Some(Value::String(case)) if cases.contains(&case.as_str()) => Some(case.as_str()),
            _ => None,
        };
        if attribute == "type" {
            self.check(
                attribute,
                value,
                &[Rule::String, Rule::Required, Rule::Enum(case.is_some())],
            );
        } else {
            self.check(attribute, value, &[Rule::Required, Rule::Enum(case.is_some())]);
        }

        case
    }

    fn finish(self) -> laravel::Result<()> {
        if self.errors.is_empty() {
            Ok(())
        } else {
            Err(self.errors.into())
        }
    }
}

/// A missing value or one of only whitespace, which only `required` checks.
fn is_blank(value: &Value) -> bool {
    matches!(value, Value::String(text) if text.trim().is_empty())
}

/// What `required` refuses: null, blank text, an empty array.
fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.trim().is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        _ => false,
    }
}

/// The entries of an array (or object) input with their keys, as `field.*` expands.
fn items(value: Option<&Value>) -> Vec<(String, &Value)> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .enumerate()
            .map(|(index, item)| (index.to_string(), item))
            .collect(),
        Some(Value::Object(fields)) => fields.iter().map(|(key, item)| (key.clone(), item)).collect(),
        _ => Vec::new(),
    }
}

/// A validated text field.
fn text(value: Option<&Value>) -> String {
    value.map(php_text).unwrap_or_default()
}
