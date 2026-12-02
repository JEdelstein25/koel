//! `PlaylistController`: the user's playlists.
//!
//! PHP binds the route's playlist (404), then validates the form request (422), then authorizes
//! `own` on the playlist and on the folder the request names (403), so the handlers do the same
//! in that order. The form requests' rules run as PHP's validator runs them: every rule of a
//! field, reporting each failure, with `nullable` fields skipped when `null` and `exists` skipped
//! once the field has failed another rule.
//!
//! `GET api/playlists/{playlist}` has no controller method (PHP's 500) and stays in PHP.

use laravel::db::{self, col};
use laravel::http::{NoContent, Request, Response, StatusCode};
use laravel::prelude::*;
use laravel::validation::{InvalidInput, Sometimes};
use serde_json::Value;

use crate::helpers::php;
use crate::http::errors::{model_not_found, route_model_not_found};
use crate::http::handlers::hidden_songs::{self, children, php_text};
use crate::http::resources;
use crate::models::{Playlist, PlaylistFolder, SmartPlaylistRuleGroup, User, UuidKey};
use crate::policies::{PlaylistFolderPolicy, PlaylistPolicy};
use crate::queries::Viewer;
use crate::repositories::{playlists, songs};
use crate::rules::is_image_data;
use crate::services::playlist_service::{
    self as service, PlaylistBothSongsAndRulesProvided, PlaylistCreateData, PlaylistUpdateData,
};
use crate::services::{license, queue_service};

/// The fields of `PlaylistStoreRequest` and `PlaylistUpdateRequest`.
#[laravel::input]
#[validate(authenticated)]
pub struct PlaylistInput {
    name: Sometimes<Option<Value>>,
    songs: Sometimes<Option<Value>>,
    description: Sometimes<Option<Value>>,
    rules: Sometimes<Option<Value>>,
    folder_id: Sometimes<Option<Value>>,
    folder_name: Sometimes<Option<Value>>,
    cover: Sometimes<Option<Value>>,
}

/// `GET api/playlists`: the playlists the user owns, and in Plus the ones they collaborate on.
pub async fn index(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    let viewer = Viewer::new(&user, license::edition().await?).await?;
    let mut data = Vec::new();
    for playlist in playlists::get_all_accessible_by_user(&viewer).await? {
        data.push(resources::playlist(&playlist, &user).await?);
    }

    Ok(crate::http::php_json(&Value::Array(data)))
}

/// `POST api/playlists`: a new playlist (201), smart when it has rules.
pub async fn store(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let input: PlaylistInput = request.validate().await?;
    validate(&input, &user, Form::Store).await?;
    if let Some(refused) = authorize_folder(&request, &input, &user).await? {
        return Ok(refused);
    }

    // `Arr::wrap($this->songs)`. With rules, the service refuses any songs; without, `addPlayables`
    // keys an array by each id, which a list can't be (PHP's TypeError).
    let rule_groups = rule_groups(&input);
    let songs = given(&input.songs).map(wrap).unwrap_or_default();
    let playable_ids = if rule_groups.is_some() {
        songs.into_iter().map(php_text).collect()
    } else {
        songs
            .into_iter()
            .map(|id| php::string(id).ok_or_else(|| laravel::Error::msg("Illegal offset type")))
            .collect::<laravel::Result<_>>()?
    };

    let data = PlaylistCreateData {
        name: name(&input)?,
        description: text(given(&input.description)),
        folder_id: optional_text(given(&input.folder_id))?,
        folder_name: optional_text(given(&input.folder_name))?,
        cover: optional_text(given(&input.cover))?,
        playable_ids,
        rule_groups,
    };

    let playlist = match service::create_playlist(data, &user).await {
        Ok(playlist) => playlist,
        Err(error) if error.downcast_ref::<PlaylistBothSongsAndRulesProvided>().is_some() => {
            let mut errors = InvalidInput::new();
            errors.add("songs", error.to_string());
            return Err(errors.into());
        }
        Err(error) => return Err(error),
    };

    Ok(crate::http::php_json(&resources::playlist(&playlist, &user).await?).with_status(StatusCode::CREATED))
}

/// `PUT|PATCH api/playlists/{playlist}`: replaces the playlist's details and moves it between its
/// owner's folders.
pub async fn update(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(mut playlist) = Playlist::find(UuidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "Playlist", &id);
    };

    let input: PlaylistInput = request.validate().await?;
    validate(&input, &user, Form::Update).await?;
    user.authorize(PlaylistPolicy::own, &playlist).await?;
    if let Some(refused) = authorize_folder(&request, &input, &user).await? {
        return Ok(refused);
    }

    let data = PlaylistUpdateData {
        name: name(&input)?,
        description: text(given(&input.description)),
        folder_id: optional_text(given(&input.folder_id))?,
        folder_name: optional_text(given(&input.folder_name))?,
        // `optionalImageInput`: a present `null` is an empty string, which removes the cover.
        cover: given(&input.cover).map(|cover| text(Some(cover))),
        rule_groups: rule_groups(&input),
    };
    service::update_playlist(&mut playlist, data).await?;

    let playlist = Playlist::find(playlist.id.clone())
        .await?
        .expect("the playlist was just updated");

    Ok(crate::http::php_json(&resources::playlist(&playlist, &user).await?))
}

/// `DELETE api/playlists/{playlist}`.
pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(playlist) = Playlist::find(UuidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "Playlist", &id);
    };
    user.authorize(PlaylistPolicy::own, &playlist).await?;

    service::delete_playlist(playlist).await?;

    Ok(NoContent.into_response())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    Store,
    Update,
}

/// The form request's rules: `PlaylistStoreRequest`'s, or `PlaylistUpdateRequest`'s, which has no
/// `songs` and requires `cover` to be text.
async fn validate(input: &PlaylistInput, user: &User, form: Form) -> laravel::Result<()> {
    let mut errors = InvalidInput::new();

    // `required`
    if given(&input.name).is_none_or(is_empty) {
        errors.add("name", "The name field is required.");
    }

    // `array`, `AllPlayablesAreAccessibleBy`
    if form == Form::Store
        && let Some(songs) = given(&input.songs)
    {
        if !is_array(songs) {
            errors.add("songs", "The songs must be an array.");
        }
        // As many accessible songs as `Arr::wrap($value)` has distinct items, bound as PHP binds
        // them (an integer or `true` can match ids on MariaDB).
        let items: Vec<Value> = wrap(songs).into_iter().cloned().collect();
        let (expected, ids) = queue_service::where_in(&items)?;
        if expected > 0 {
            let viewer = Viewer::new(user, license::edition().await?).await?;
            if songs::count_accessible_by_bound_ids(&ids, &viewer).await? != expected as u64 {
                errors.add(
                    "songs",
                    "Not all songs or episodes exist in the database or are accessible by the user.",
                );
            }
        }
    }

    // `string`, `sometimes`, `nullable`
    if let Some(description) = filled(&input.description)
        && !description.is_string()
    {
        errors.add("description", "The description must be a string.");
    }

    // `array`, `nullable`, `ValidSmartPlaylistRulePayload`
    if let Some(rules) = filled(&input.rules) {
        if !is_array(rules) {
            errors.add("rules", "The rules must be an array.");
        }
        if SmartPlaylistRuleGroup::many_from_payload(rules).is_err() {
            errors.add("rules", "Invalid smart playlist rules");
        }
    }

    // `ValidatesPlaylistFolder`: `folder_id` is `nullable`, `sometimes`, `prohibits:folder_name` and
    // `exists` among the user's folders; `folder_name` is `nullable`, `sometimes`,
    // `prohibits:folder_id`, `string` and `max:191`.
    let prohibited = |field: &Sometimes<Option<Value>>, other: &Sometimes<Option<Value>>| {
        filled(field).is_some_and(|value| !is_empty(value)) && given(other).is_some_and(|value| !is_empty(value))
    };
    if let Some(folder_id) = filled(&input.folder_id) {
        if prohibited(&input.folder_id, &input.folder_name) {
            errors.add(
                "folder_id",
                "The folder id field prohibits folder name from being present.",
            );
        } else if !folder_exists(folder_id, user).await? {
            errors.add("folder_id", "The selected folder id is invalid.");
        }
    }
    if let Some(folder_name) = filled(&input.folder_name) {
        if prohibited(&input.folder_name, &input.folder_id) {
            errors.add(
                "folder_name",
                "The folder name field prohibits folder id from being present.",
            );
        }
        if !folder_name.is_string() {
            errors.add("folder_name", "The folder name must be a string.");
        }
        // Laravel's `getSize` without a `numeric` rule: an array's count, else the text's length.
        let size = match folder_name {
            Value::Array(items) => items.len(),
            Value::Object(fields) => fields.len(),
            value => php::string(value).unwrap_or_default().chars().count(),
        };
        if size > 191 {
            errors.add("folder_name", "The folder name may not be greater than 191 characters.");
        }
    }

    // `sometimes`, `nullable`, `ValidImageData`, and for an update `string` first.
    if let Some(cover) = filled(&input.cover) {
        if form == Form::Update && !cover.is_string() {
            errors.add("cover", "The cover must be a string.");
        }
        if !php::string(cover).is_some_and(|cover| is_image_data(&cover)) {
            errors.add("cover", "Invalid image for cover");
        }
    }

    if errors.is_empty() { Ok(()) } else { Err(errors.into()) }
}

/// `Rule::exists(PlaylistFolder::class, 'id')->where('user_id', $user->id)`, with PHP's bindings
/// and its handling of lists (`hidden_songs::exists`).
async fn folder_exists(folder_id: &Value, user: &User) -> laravel::Result<bool> {
    let items = children(folder_id).unwrap_or_else(|| vec![folder_id]);
    let query = db::table("playlist_folders").filter(col("user_id").eq(user.id));

    Ok(hidden_songs::exists(&items, query, "id").await?.is_some())
}

/// `if ($request->folder_id) $this->authorize('own', $this->folderRepository->getOne(..))`.
async fn authorize_folder(request: &Request, input: &PlaylistInput, user: &User) -> laravel::Result<Option<Response>> {
    let Some(folder_id) = filled(&input.folder_id).filter(|id| php::truthy_value(id)) else {
        return Ok(None);
    };
    // `findOrFail` of a list returns a collection, which the policy refuses (PHP's TypeError).
    if children(folder_id).is_some() {
        return Err(laravel::Error::msg("PlaylistFolderPolicy::own() takes one folder"));
    }
    // `whereKey` casts the id to text for a string key, unlike `exists`.
    let folder_id = php_text(folder_id);
    let Some(folder) = PlaylistFolder::find(UuidKey::new(folder_id.clone())).await? else {
        return model_not_found(request, "PlaylistFolder", &folder_id).map(Some);
    };
    user.authorize(PlaylistFolderPolicy::own, &folder).await?;

    Ok(None)
}

/// `$this->name`, which PHP's `string $name` coerces from a scalar and refuses as an array.
fn name(input: &PlaylistInput) -> laravel::Result<String> {
    given(&input.name)
        .and_then(php::string)
        .ok_or_else(|| laravel::Error::msg("The playlist name must be text"))
}

/// `$this->rules ? SmartPlaylistRuleGroupCollection::create(Arr::wrap($this->rules)) : null`.
fn rule_groups(input: &PlaylistInput) -> Option<Vec<SmartPlaylistRuleGroup>> {
    filled(&input.rules)
        .filter(|rules| php::truthy_value(rules))
        .and_then(|rules| SmartPlaylistRuleGroup::many_from_payload(rules).ok())
}

/// A field as Laravel's rules see it: `None` when the request leaves it out, `Value::Null` when
/// it sends `null` (or blank text, which the input middleware turns into `null`).
fn given(field: &Sometimes<Option<Value>>) -> Option<&Value> {
    match field {
        Sometimes::Missing => None,
        Sometimes::Present(value) => Some(value.as_ref().unwrap_or(&Value::Null)),
    }
}

/// A present, non-null field, the only kind a `nullable` field's other rules check.
fn filled(field: &Sometimes<Option<Value>>) -> Option<&Value> {
    given(field).filter(|value| !value.is_null())
}

/// `(string) $value`; a missing value is empty text.
fn text(value: Option<&Value>) -> String {
    value.and_then(php::string).unwrap_or_default()
}

/// A `?string` property set from the input: `None` for a missing or null value, and PHP's
/// `TypeError` for an array.
fn optional_text(value: Option<&Value>) -> laravel::Result<Option<String>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(value) => php::string(value)
            .map(Some)
            .ok_or_else(|| laravel::Error::msg("Array to string conversion")),
    }
}

/// `Arr::wrap`: the items of an array or object, nothing for null, else the value.
fn wrap(value: &Value) -> Vec<&Value> {
    match value {
        Value::Null => Vec::new(),
        Value::Array(items) => items.iter().collect(),
        Value::Object(fields) => fields.values().collect(),
        value => vec![value],
    }
}

fn is_array(value: &Value) -> bool {
    matches!(value, Value::Array(_) | Value::Object(_))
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
