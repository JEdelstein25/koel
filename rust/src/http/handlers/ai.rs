//! `AiController`: `POST api/ai/prompt`, the AI assistant endpoint, `#[RequiresPlus]` with
//! `throttle:10,1`.
//!
//! PHP's middleware run in their priority order — the throttle, then the auth, then
//! `#[RequiresPlus]` — and the form request validates (422) after them, before the controller
//! answers 404 unless the organization's AI settings are usable. The route is registered with
//! that order (`routes/api.rs`), so the handler starts at the validation.
//!
//! PHP binds the agent's shared pieces as container singletons (`AiAssistantResult`,
//! `AiRequestContext`), so the tools write to the same result the controller reads; here the
//! handler holds them and passes them to the agent's tools. An `AiException` (an error in the
//! provider's answer, rate limits, missing credits, an overloaded provider) is answered 500 with
//! its message, `action: null` and `data: []`; any other error goes to the framework as PHP's
//! uncaught exceptions do.

use std::sync::Arc;

use laravel::http::{Request, Response, StatusCode};
use laravel::prelude::*;
use serde_json::json;

use crate::ai::{
    AiError, agents::KoelAssistant, context::AiRequestContext, conversations::Conversation, result::AiAssistantResult,
    services::register_organization_provider,
};
use crate::http::{errors, php_json};
use crate::models::{Organization, User};
use crate::services::setting_service;

/// PHP's `RemembersConversations` names the agent its messages belong to.
const AGENT: &str = "App\\Ai\\Agents\\KoelAssistant";

/// `AiRequest`.
#[laravel::input]
#[validate(authenticated)]
pub struct Prompt {
    #[validate(required, max_length(500))]
    prompt: String,
    current_song_id: Option<String>,
    current_radio_station_id: Option<String>,
    conversation_id: Option<String>,
}

/// `POST api/ai/prompt`.
pub async fn prompt(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let input: Prompt = request.validate().await?;

    let organization = Organization::find_or_fail(user.organization_id.clone()).await?;
    let ai_settings = setting_service::get_ai_settings(&organization).await?;
    if !ai_settings.is_usable() {
        // PHP's `abort_unless($aiSettings->isUsable(), Response::HTTP_NOT_FOUND)`.
        return errors::abort(&request, 404);
    }

    let provider = register_organization_provider(&organization, &ai_settings);
    let result = Arc::new(AiAssistantResult::new());
    let context = Arc::new({
        let mut context = AiRequestContext::new(user.clone());
        if let Some(song) = input.current_song_id {
            context = context.with_current_song(song);
        }
        if let Some(station) = input.current_radio_station_id {
            context = context.with_current_radio_station(station);
        }
        context
    });

    let agent = KoelAssistant::make().agent(&context, &result);

    // `if ($conversationId)`: an empty string starts a new conversation, as PHP's falsy check
    // does. A conversation the user doesn't own starts a new one (the decision on #8).
    let mut conversation = match input.conversation_id.as_deref().filter(|id| !id.is_empty()) {
        Some(id) => Conversation::resume(AGENT, user.id, id).await?,
        None => Conversation::start(AGENT, user.id),
    };

    let response = match conversation.prompt(&agent, &provider, &input.prompt).await {
        Ok(response) => response,
        Err(error) => {
            let Some(ai_error) = error.downcast_ref::<AiError>() else {
                return Err(error);
            };

            return Ok(php_json(&json!({
                "message": ai_error.to_string(),
                "action": None::<String>,
                "data": [],
            }))
            .with_status(StatusCode::INTERNAL_SERVER_ERROR));
        }
    };

    Ok(php_json(&json!({
        "message": response.text,
        "action": result.outcome().action(),
        "data": result.serialize(&user).await?,
        "conversation_id": conversation.id(),
    })))
}
