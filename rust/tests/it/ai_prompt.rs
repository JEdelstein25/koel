//! Port of tests/Feature/KoelPlus/Ai/AiControllerTest.php: `POST api/ai/prompt` prompts the
//! assistant with the organization's provider and key, and refuses a request that isn't
//! authenticated, Plus, or valid, or whose organization hasn't turned the assistant on.
//!
//! PHP's `KoelAssistant::fake()` script and assertions become the [`FakeGateway`], whose first
//! request is the agent's prompt (a new conversation's title request follows it). The provider
//! error's 500 the endpoint answers, which the controller catches, has no PHP test: the last test
//! covers it with a gateway that fails the way laravel/ai's `AiException` errors do.

use std::sync::Arc;

use app::ai::fake::FakeGateway;
use app::ai::{AiError, GatewayRequest, GatewayResponse, Lab, Message, TextGateway};
use app::enums::Edition;
use app::models::{Organization, User};
use app::services::license::LicenseStatus;
use app::services::setting_service;
use app::services::token_manager;
use async_trait::async_trait;
use laravel::testing::prelude::*;
use laravel::testing::TestResponse;
use serde_json::{Value, json};

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

async fn enable_ai(organization: &Organization) -> laravel::Result<()> {
    setting_service::update_ai_settings(organization, true, Lab::Anthropic, Some("sk-ant-test")).await
}

fn fake(app: &Application, responses: impl IntoIterator<Item = GatewayResponse>) -> Arc<FakeGateway> {
    let gateway = Arc::new(FakeGateway::new(responses));
    app.swap_as(Arc::clone(&gateway) as Arc<dyn TextGateway>);
    gateway
}

async fn post(app: &Application, user: &User, body: Value) -> laravel::Result<TestResponse> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;

    Ok(app
        .post("/api/ai/prompt")
        .token(token)
        .header("accept", "application/json")
        .json(body)
        .await)
}

/// The request a gateway that never answers records nothing of.
fn no_requests(gateway: &FakeGateway) -> bool {
    gateway.requests().is_empty()
}

#[laravel::test]
async fn prompts_the_agent(app: Application) -> laravel::Result<()> {
    plus(&app);
    let gateway =
        fake(&app, [GatewayResponse::text("Hello, how can I help you with your music?")]);
    let user = User::factory().create().await?;
    enable_ai(&Organization::default_organization().await?).await?;

    let response = post(&app, &user, json!({ "prompt": "Play some jazz" })).await?;

    response.assert_ok();
    response.assert_json_structure(json!(["message", "action", "data", "conversation_id"]));
    assert_eq!(response.json()["message"], "Hello, how can I help you with your music?");
    assert_eq!(response.json()["action"], Value::Null);
    assert_eq!(response.json()["data"], json!([]));
    assert!(response.json()["conversation_id"].as_str().is_some_and(|id| !id.is_empty()));

    // PHP's `KoelAssistant::assertPrompted($prompt->contains('Play some jazz'))`.
    let prompt = &gateway.requests()[0];
    assert!(prompt
        .messages
        .iter()
        .any(|message| matches!(message, Message::User(text) if text.contains("Play some jazz"))));

    Ok(())
}

#[laravel::test]
async fn prompts_with_the_provider_and_key_of_the_organization(app: Application) -> laravel::Result<()> {
    plus(&app);
    let gateway = fake(&app, [GatewayResponse::text("Sure.")]);
    let user = User::factory().create().await?;
    enable_ai(&Organization::default_organization().await?).await?;

    post(&app, &user, json!({ "prompt": "Play some jazz" })).await?.assert_ok();

    let prompt = &gateway.requests()[0];
    assert_eq!(prompt.lab, Lab::Anthropic);
    assert_eq!(prompt.key, "sk-ant-test");
    assert!(prompt.provider.starts_with("organization-"));

    Ok(())
}

#[laravel::test]
async fn refuses_an_organization_without_the_assistant(app: Application) -> laravel::Result<()> {
    plus(&app);
    let gateway = fake(&app, Vec::<GatewayResponse>::new());
    let user = User::factory().create().await?;

    post(&app, &user, json!({ "prompt": "Play some jazz" })).await?.assert_not_found();

    assert!(no_requests(&gateway));

    Ok(())
}

#[laravel::test]
async fn requires_authentication(app: Application) -> laravel::Result<()> {
    plus(&app);
    let gateway = fake(&app, Vec::<GatewayResponse>::new());

    app.post("/api/ai/prompt")
        .header("accept", "application/json")
        .json(json!({ "prompt": "Play some jazz" }))
        .await
        .assert_status(401);

    assert!(no_requests(&gateway));

    Ok(())
}

#[laravel::test]
async fn validates_prompt_is_required(app: Application) -> laravel::Result<()> {
    plus(&app);
    let gateway = fake(&app, Vec::<GatewayResponse>::new());
    let user = User::factory().create().await?;
    enable_ai(&Organization::default_organization().await?).await?;

    post(&app, &user, json!({})).await?.assert_unprocessable();

    assert!(no_requests(&gateway));

    Ok(())
}

#[laravel::test]
async fn validates_prompt_max_length(app: Application) -> laravel::Result<()> {
    plus(&app);
    let gateway = fake(&app, Vec::<GatewayResponse>::new());
    let user = User::factory().create().await?;
    enable_ai(&Organization::default_organization().await?).await?;

    post(&app, &user, json!({ "prompt": "a".repeat(501) })).await?.assert_unprocessable();

    assert!(no_requests(&gateway));

    Ok(())
}

/// The gateway whose answer is the lab's error, as laravel/ai's `AiException` errors reach the
/// controller: a rate limit, missing credits, or an overloaded provider.
struct FailingGateway;

#[async_trait]
impl TextGateway for FailingGateway {
    async fn generate(&self, _: &GatewayRequest<'_>) -> laravel::Result<GatewayResponse> {
        Err(AiError("The provider is overloaded.".into()).into())
    }
}

#[laravel::test]
async fn answers_a_provider_error_with_a_500(app: Application) -> laravel::Result<()> {
    plus(&app);
    app.swap_as(Arc::new(FailingGateway) as Arc<dyn TextGateway>);
    let user = User::factory().create().await?;
    enable_ai(&Organization::default_organization().await?).await?;

    post(&app, &user, json!({ "prompt": "Play some jazz" }))
        .await?
        .assert_status(500)
        .assert_exact_json(json!({
            "message": "The provider is overloaded.",
            "action": null,
            "data": [],
        }));

    Ok(())
}
