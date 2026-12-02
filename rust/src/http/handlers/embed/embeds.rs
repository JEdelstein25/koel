//! `EmbedController`: resolving a user's embed of something, and the public payload an embed
//! renders from.

use laravel::http::{Request, Response, StatusCode};
use laravel::prelude::*;
use laravel::validation::{InvalidInput, Sometimes};
use serde_json::{Value, json};

use crate::config::koel::Koel;
use crate::http::errors::{self, route_model_not_found};
use crate::http::resources::{self, ResourceContext, embed as resource};
use crate::models::{Embed, EmbeddableType, UlidKey, User};
use crate::repositories::themes;
use crate::services::embed;
use crate::services::license;
use crate::services::streamer::audio_url_signer::embed_stream_signer;
use crate::values::embed::EmbedOptions;

/// `ResolveEmbedRequest`'s fields, as the input middleware leaves them (trimmed, blank text null).
#[laravel::input]
#[validate(authenticated)]
pub struct ResolveInput {
    embeddable_id: Sometimes<Option<Value>>,
    embeddable_type: Sometimes<Option<Value>>,
}

/// `POST api/embeds/resolve`: the user's embed of the embeddable (`201` when it's new), after the
/// `embed` policy allows it.
pub async fn resolve(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let input: ResolveInput = request.validate().await?;
    let (kind, id) = validate(&input)?;

    let Some(embeddable) = embed::find_embeddable(kind, id.as_deref(), &user).await? else {
        return errors::abort(&request, 404);
    };
    embeddable.authorize_embedding(&user).await?;

    let (embed, created) = embed::resolve_embed(kind, &embeddable, &user).await?;
    let context = ResourceContext::for_user(&user, license::edition().await?).await?;
    let rendered = resource::embeddable(&embeddable, &context, Some(&user)).await?;
    let response = crate::http::php_json(&resource::embed(&embed, &user, rendered, None, &context));

    // A JSON resource of a model `firstOrCreate` just inserted answers `201`.
    Ok(if created {
        response.with_status(StatusCode::CREATED)
    } else {
        response
    })
}

/// `ResolveEmbedRequest`'s rules: `embeddable_id` is `required` unless the type is `favorites`,
/// `nullable` and `string`; `embeddable_type` is `required` and one of `EmbeddableType`'s cases.
fn validate(input: &ResolveInput) -> laravel::Result<(EmbeddableType, Option<String>)> {
    let given = |field: &Sometimes<Option<Value>>| match field {
        Sometimes::Missing => None,
        Sometimes::Present(value) => Some(value.clone().unwrap_or(Value::Null)),
    };
    let is_empty = |value: &Option<Value>| match value {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => text.trim().is_empty(),
        Some(Value::Array(items)) => items.is_empty(),
        Some(Value::Object(fields)) => fields.is_empty(),
        Some(_) => false,
    };
    let (id, kind) = (given(&input.embeddable_id), given(&input.embeddable_type));
    let mut errors = InvalidInput::new();

    let required = kind.as_ref().and_then(Value::as_str) != Some("favorites");
    if required && is_empty(&id) {
        errors.add("embeddable_id", "The embeddable id field is required.");
    } else if !matches!(id, None | Some(Value::Null | Value::String(_))) {
        errors.add("embeddable_id", "The embeddable id must be a string.");
    }

    let case = match &kind {
        Some(Value::String(case)) => serde_json::from_value::<EmbeddableType>(json!(case)).ok(),
        _ => None,
    };
    if is_empty(&kind) {
        errors.add("embeddable_type", "The embeddable type field is required.");
    } else if case.is_none() {
        errors.add("embeddable_type", "The selected embeddable type is invalid.");
    }

    if !errors.is_empty() {
        return Err(errors.into());
    }

    Ok((
        case.expect("validated"),
        id.and_then(|id| id.as_str().map(str::to_owned)),
    ))
}

/// `GET api/embeds/{embed}/{options}` (public, behind the `embeds` throttle): what the embed shows,
/// its songs with their signed stream URLs, the options, and in Plus the owner's theme the options
/// name. `404` once the owner may no longer embed it.
///
/// PHP binds the embed before `embeds.enabled` runs (`SubstituteBindings` has priority), so the
/// check is here, after the lookup.
pub async fn payload(Params((id, options)): Params<(String, String)>, request: Request) -> laravel::Result<Response> {
    let Some(embed) = Embed::find(UlidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "Embed", &id);
    };
    if !laravel::config().section::<Koel>().embed_enabled {
        return errors::abort(&request, 404);
    }

    let owner = User::find_or_fail(embed.user_id).await?;
    let embeddable = match embed::find_embeddable(embed.embeddable_type, embed.embeddable_id.as_deref(), &owner).await?
    {
        Some(embeddable) if embeddable.can_be_embedded_by(&owner).await? => embeddable,
        _ => return errors::abort(&request, 404),
    };

    let edition = license::edition().await?;
    let decoded = EmbedOptions::from_encrypted(&options, edition);
    let theme = if edition.is_plus() {
        themes::find_user_theme_by_id(&decoded.theme, owner.id).await?
    } else {
        None
    };

    let context = ResourceContext::embedding(edition, embed_stream_signer(embed.id.as_str(), &options));
    let rendered = resource::embeddable(&embeddable, &context, None).await?;
    let playables = embed::get_playables(&embeddable, &owner, edition).await?;
    let playables = resource::playables(&playables, &context);

    Ok(crate::http::php_json(&json!({
        "embed": resource::embed(&embed, &owner, rendered, Some(playables), &context),
        "options": resource::embed_options(&decoded),
        "theme": theme.as_ref().map(resources::theme),
    })))
}
