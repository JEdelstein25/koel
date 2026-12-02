//! `CreatePlaylistCollaborationTokenController`, `AcceptPlaylistCollaborationInviteController` and
//! `PlaylistCollaboratorController` (`#[RequiresPlus]`): inviting collaborators to a playlist,
//! joining one with an invite, and listing and removing its collaborators.
//!
//! PHP binds the route's playlist (404) before `RestrictPlusFeatures` (Community's 404), then
//! validates the form request (422) and authorizes (403), so the handlers do the same in that order.

use laravel::http::{NoContent, Request, Response, StatusCode};
use laravel::prelude::*;
use laravel::validation::InvalidInput;
use serde_json::{Value, json};

use crate::http::errors::{model_not_found, route_model_not_found};
use crate::http::handlers::hidden_songs::{self, children, php_text, required};
use crate::http::middleware::refuse_unless_plus;
use crate::http::{QueryParam, normalize_input, php_json, query_param, resources};
use crate::models::{Playlist, User, UuidKey};
use crate::policies::PlaylistPolicy;
use crate::services::playlist_collaboration_service::{
    self as service, CannotRemoveOwnerFromPlaylist, NotAPlaylistCollaborator, PlaylistCollaborationTokenExpired,
};

#[laravel::input]
#[validate(authenticated)]
pub struct CollaborationInput {
    token: Option<Value>,
    collaborator: Option<Value>,
}

/// `POST api/playlists/{playlist}/collaborators/invite`: a new invite token, for the owner of a
/// regular playlist.
pub async fn invite(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(playlist) = Playlist::find(UuidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "Playlist", &id);
    };
    if let Some(refused) = refuse_unless_plus(&request, 404).await? {
        return Ok(refused);
    }
    user.authorize(PlaylistPolicy::invite_collaborators, &playlist).await?;

    let token = service::create_token(&playlist).await?;

    // `PlaylistCollaborationTokenResource` of a model just created: 201.
    Ok(php_json(&json!({
        "type": "playlist_collaboration_tokens",
        "token": token.token,
    }))
    .with_status(StatusCode::CREATED))
}

/// `POST api/playlists/collaborators/accept {token}`: joins the token's playlist and answers with
/// it.
pub async fn accept(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let token = string_argument(token_input(&request).await?)?;

    let (playlist, was_collaborative) = match service::accept_using_token(&token, &user).await {
        Ok(accepted) => accepted,
        Err(error) if error.downcast_ref::<PlaylistCollaborationTokenExpired>().is_some() => {
            // The exception renders this JSON for every client.
            return Ok(php_json(&json!({ "message": error.to_string() })).with_status(StatusCode::NOT_FOUND));
        }
        Err(error) => return Err(error),
    };

    let mut data = resources::playlist(&playlist, &user).await?;
    // PHP's resource reads the `collaborators` relation `addCollaborator` loaded before attaching
    // the user, so it answers whether the playlist was collaborative before they joined.
    data["is_collaborative"] = Value::Bool(was_collaborative);

    Ok(php_json(&data))
}

/// `GET api/playlists/{playlist}/collaborators`: the owner and collaborators, for any of them.
pub async fn index(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(playlist) = Playlist::find(UuidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "Playlist", &id);
    };
    if let Some(refused) = refuse_unless_plus(&request, 404).await? {
        return Ok(refused);
    }
    user.authorize(PlaylistPolicy::collaborate, &playlist).await?;

    let collaborators = service::get_collaborators(&playlist, true).await?;

    Ok(php_json(&Value::Array(
        collaborators.iter().map(service::collaborator).collect(),
    )))
}

/// `DELETE api/playlists/{playlist}/collaborators {collaborator}`: the owner removes a
/// collaborator, with the songs they added.
pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(playlist) = Playlist::find(UuidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "Playlist", &id);
    };
    if let Some(refused) = refuse_unless_plus(&request, 404).await? {
        return Ok(refused);
    }

    // `PlaylistCollaboratorDestroyRequest`: `collaborator: [required, exists:users,public_id]`,
    // bound as PHP binds it (an integer compares as a number on MySQL and MariaDB).
    let input: CollaborationInput = request.validate().await?;
    let mut errors = InvalidInput::new();
    let Some(value) = required(normalize_input(input.collaborator)) else {
        errors.add("collaborator", "The collaborator field is required.");
        return Err(errors.into());
    };
    let items = children(&value).unwrap_or_else(|| vec![&value]);
    if hidden_songs::exists(&items, laravel::db::table("users"), "public_id")
        .await?
        .is_none()
    {
        errors.add("collaborator", "The selected collaborator is invalid.");
        return Err(errors.into());
    }

    user.authorize(PlaylistPolicy::own, &playlist).await?;

    // `getOneByPublicId(string $publicId)`, which compares as text.
    let public_id = string_argument(Some(value))?;
    let Some(collaborator) = User::query()
        .filter(User::public_id.eq(public_id.as_str()))
        .first()
        .await?
    else {
        return model_not_found(&request, "User", "");
    };

    match service::remove_collaborator(&playlist, &collaborator).await {
        Ok(()) => Ok(NoContent.into_response()),
        Err(error) if error.downcast_ref::<CannotRemoveOwnerFromPlaylist>().is_some() => Err(laravel::abort_with(
            403,
            "You cannot remove yourself from your own playlist.",
        )),
        Err(error) if error.downcast_ref::<NotAPlaylistCollaborator>().is_some() => Err(laravel::abort_with(
            404,
            "This user is not a collaborator of this playlist.",
        )),
        Err(error) => Err(error),
    }
}

/// `request('token')`: the body's value, else the query string's, after koel's `TrimStrings` and
/// `ConvertEmptyStringsToNull`.
async fn token_input(request: &Request) -> laravel::Result<Option<Value>> {
    let input: CollaborationInput = request.validate().await?;
    if let Some(token) = input.token {
        return Ok(normalize_input(Some(token)));
    }

    Ok(match query_param(request, "token") {
        QueryParam::Text(text) => Some(Value::String(text)),
        QueryParam::Array => Some(json!([])),
        QueryParam::Missing | QueryParam::Null => None,
    })
}

/// A value passed to a `string` parameter in PHP's coercive mode: a scalar becomes text, while
/// null and arrays are a `TypeError` (PHP's 500).
fn string_argument(value: Option<Value>) -> laravel::Result<String> {
    match value {
        None | Some(Value::Null | Value::Array(_) | Value::Object(_)) => Err(laravel::Error::msg(
            "TypeError: the value doesn't fit a string parameter",
        )),
        Some(value) => Ok(php_text(&value)),
    }
}
