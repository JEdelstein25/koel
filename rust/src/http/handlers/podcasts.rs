//! `PodcastController`, `PodcastEpisodeController` and `UnsubscribeFromPodcastController`, behind
//! `podcasts.enabled`.
//!
//! PHP binds `{podcast}` before `podcasts.enabled` runs, so with podcasts turned off an unknown
//! podcast is still the binding's 404. `POST api/podcasts` runs `HandleDemoMode` (a route
//! middleware here) before `podcasts.enabled`, then validates, then authorizes.

use laravel::http::{Request, Response, StatusCode};
use laravel::prelude::*;
use laravel::validation::invalid;
use serde_json::{Value, json};

use super::songs::collection;
use super::viewing;
use crate::config::koel::Koel;
use crate::http::errors::{self, model_not_found, route_model_not_found};
use crate::http::resources;
use crate::http::{php_json, query_boolean};
use crate::models::{Podcast, PodcastUser, User, UuidKey};
use crate::policies::PodcastPolicy;
use crate::repositories::{podcasts, songs};
use crate::rules::{IsUrl, SafeUrl};
use crate::services::podcast_service::{self, PodcastError};

/// `EnsurePodcastsEnabled`: a plain 404 (koel's 404 page for a browser) when podcasts are off.
pub(super) fn refuse_unless_enabled(request: &Request) -> Option<laravel::Result<Response>> {
    (!laravel::config().section::<Koel>().podcasts_enabled).then(|| errors::abort(request, 404))
}

/// The bound `{podcast}`, or the binding's 404.
async fn bind(id: &str, request: &Request) -> laravel::Result<Result<Podcast, Response>> {
    match Podcast::find(UuidKey::new(id)).await? {
        Some(podcast) => Ok(Ok(podcast)),
        None => route_model_not_found(request, "Podcast", id).map(Err),
    }
}

/// `GET api/podcasts`: the podcasts the user subscribes to, with `favorites_only` only those they
/// favorited.
pub async fn index(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    if let Some(refused) = refuse_unless_enabled(&request) {
        return refused;
    }

    let (viewer, _) = viewing(&user).await?;
    let rows = podcasts::get_all_subscribed_by_user(query_boolean(&request, "favorites_only"), &viewer).await?;
    let items: Vec<Value> = rows
        .iter()
        .filter_map(|row| {
            let subscription = row.subscription.as_ref()?;
            Some(resources::podcast(&row.podcast, subscription))
        })
        .collect();

    Ok(php_json(&Value::Array(items)))
}

/// `PodcastStoreRequest`.
#[laravel::input]
#[validate(authenticated)]
pub struct StorePodcast {
    #[validate(required, IsUrl, SafeUrl)]
    url: Option<Value>,
}

/// `POST api/podcasts`: subscribes the user to the feed or Apple Podcasts link at `url`, `201`
/// when koel didn't have the podcast yet. Already subscribing is a `409`, an Apple Podcasts link
/// without a public feed a `422`, and a feed that can't be read PHP's `500`.
pub async fn store(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    if let Some(refused) = refuse_unless_enabled(&request) {
        return refused;
    }

    let input: StorePodcast = request.validate().await?;
    user.authorize(PodcastPolicy::create, ()).await?;
    let url = input.url.as_ref().and_then(Value::as_str).unwrap_or_default();

    let (podcast, created) = match podcast_service::add_podcast_created(url, &user).await {
        Ok(added) => added,
        Err(error) => match error.downcast_ref::<PodcastError>() {
            Some(PodcastError::AlreadySubscribed { .. }) => {
                return Err(laravel::abort_with(409, "You have already subscribed to this podcast."));
            }
            Some(PodcastError::ApplePodcastsFeedNotFound { .. }) => {
                invalid!(url => "Couldn't find this podcast's feed on Apple Podcasts.");
            }
            _ => return Err(error),
        },
    };

    let mut response = php_json(&resources::podcast(&podcast, &subscription(&user, &podcast).await?));
    if created {
        *response.status_mut() = StatusCode::CREATED;
    }

    Ok(response)
}

/// The user's subscription to the podcast, which PHP's resource finds with `subscribers->sole()`.
async fn subscription(user: &User, podcast: &Podcast) -> laravel::Result<PodcastUser> {
    PodcastUser::query()
        .filter(PodcastUser::user_id.eq(user.id) & PodcastUser::podcast_id.eq(podcast.id.clone()))
        .sole()
        .await
}

/// `GET api/podcasts/{podcast}`: the podcast as bound, without the viewer's favorite status and
/// rating (`null` and `0`, as PHP renders it), for a subscriber only. Admins get no pass.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let podcast = match bind(&id, &request).await? {
        Ok(podcast) => podcast,
        Err(response) => return Ok(response),
    };
    if let Some(refused) = refuse_unless_enabled(&request) {
        return refused;
    }
    user.authorize(PodcastPolicy::view, &podcast).await?;

    Ok(php_json(&resources::podcast(
        &podcast,
        &subscription(&user, &podcast).await?,
    )))
}

/// `GET api/podcasts/{podcast}/episodes`: the episodes, newest first, after syncing the feed
/// when `refresh` is set.
pub async fn episodes(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let podcast = match bind(&id, &request).await? {
        Ok(podcast) => podcast,
        Err(response) => return Ok(response),
    };
    if let Some(refused) = refuse_unless_enabled(&request) {
        return refused;
    }
    user.authorize(PodcastPolicy::view, &podcast).await?;

    let podcast_id = podcast.id.to_string();
    if query_boolean(&request, "refresh") {
        podcast_service::refresh_podcast(podcast).await?;
    }

    let (viewer, context) = viewing(&user).await?;
    Ok(collection(
        &songs::get_episodes_by_podcast(&podcast_id, &viewer).await?,
        &context,
    ))
}

/// `DELETE api/podcasts/{podcast}/subscriptions`: `400` unless the user subscribes, else `[]`.
///
/// PHP registers `DeletePodcastIfNoSubscribers` twice, so on the `sync` queue the second run can't
/// restore the podcast the first one deleted, and unsubscribing its last subscriber answers that
/// `ModelNotFoundException`'s 404 after the podcast is gone. Rust runs the job once, and answers
/// the same 404 when it deleted the podcast.
pub async fn unsubscribe(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let podcast = match bind(&id, &request).await? {
        Ok(podcast) => podcast,
        Err(response) => return Ok(response),
    };
    if let Some(refused) = refuse_unless_enabled(&request) {
        return refused;
    }
    if !user.subscribed_to_podcast(&podcast.id).await? {
        return errors::abort(&request, 400);
    }

    podcast_service::unsubscribe_user_from_podcast(&user, &podcast).await?;

    if laravel::config().queue.default == "sync" && Podcast::find(podcast.id.clone()).await?.is_none() {
        return model_not_found(&request, "Podcast", "");
    }

    Ok(php_json(&json!([])))
}
