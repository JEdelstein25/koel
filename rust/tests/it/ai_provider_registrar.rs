//! Port of tests/Unit/Ai/Services/AiProviderRegistrarTest.php: the provider the registrar builds
//! for an organization carries the organization's lab and key.
//!
//! PHP resolves the registered name through laravel/ai's manager, whose registration replaces a
//! previous provider for the same name and carries the lab's configured options; here the handler
//! builds the [`Provider`] it prompts with per request, so the tests assert what the registrar
//! returns, and the lab's own configuration (the base URLs and models) stays in config/ai, which
//! the third test checks through the cheapest model instead of PHP's `url` override.

use app::ai::services::register_organization_provider;
use app::ai::Lab;
use app::models::Organization;
use app::services::setting_service::AiSettings;
use laravel::testing::prelude::*;

fn settings(lab: Lab, key: &str) -> AiSettings {
    AiSettings { enabled: true, provider: Some(lab), api_key: Some(key.into()) }
}

#[laravel::test]
async fn register_a_provider_with_the_organization_key(_app: Application) -> laravel::Result<()> {
    let organization = Organization::factory().create().await?;

    let provider = register_organization_provider(&organization, &settings(Lab::Anthropic, "sk-ant-test"));

    assert_eq!(provider.name, format!("organization-{}", organization.id));
    assert_eq!(provider.lab, Lab::Anthropic);
    assert_eq!(provider.key, "sk-ant-test");

    Ok(())
}

#[laravel::test]
async fn replace_the_provider_when_the_key_changes(_app: Application) -> laravel::Result<()> {
    let organization = Organization::factory().create().await?;

    register_organization_provider(&organization, &settings(Lab::OpenAi, "sk-old"));

    let provider = register_organization_provider(&organization, &settings(Lab::OpenAi, "sk-new"));

    assert_eq!(provider.key, "sk-new", "a request after the change prompts with the new key");

    Ok(())
}

/// The application with an OpenAI cheapest model configured, standing in for PHP's
/// `config(['ai.providers.openai.url' => ..])`: the rest of the provider's configuration comes
/// from config/ai, which the registration leaves to the gateway.
fn cheapest_configured() -> Application {
    app::testing::configure()
        .with_env("AI_PROVIDERS_OPENAI_MODELS_TEXT_CHEAPEST", "my-cheap-model")
        .create()
}

#[laravel::test(app = cheapest_configured)]
async fn keep_the_rest_of_the_provider_configuration(_app: Application) -> laravel::Result<()> {
    let organization = Organization::factory().create().await?;

    let provider = register_organization_provider(&organization, &settings(Lab::OpenAi, "sk-test"));

    assert_eq!(provider.cheapest_text_model(), "my-cheap-model");
    assert_eq!(provider.key, "sk-test");
    // A lab the config doesn't override keeps its own default.
    let other = register_organization_provider(&organization, &settings(Lab::Anthropic, "sk-ant-test"));
    assert_eq!(other.cheapest_text_model(), Lab::Anthropic.default_cheapest_text_model());

    Ok(())
}
