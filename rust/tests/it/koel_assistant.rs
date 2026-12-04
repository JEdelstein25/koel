//! Port of tests/Unit/Ai/Agents/KoelAssistantTest.php: the assistant's tools leave a disabled
//! feature's out, and its instructions text switches with the features.
//!
//! PHP asserts the disabled feature's tools are gone and the other feature's tools are present.
//! The radio and podcast tools are issue #144's and aren't in `tools::all()` yet, so the present
//! assertions come from the computed expectation: the assistant's tools are exactly the full
//! list without a disabled feature's, which covers PHP's assertions the moment #144's tools land.
//! The absent ones are asserted by name either way.

use std::path::Path;
use std::sync::Arc;

use app::ai::agents::{KoelAssistant, PODCAST_TOOLS, RADIO_TOOLS};
use app::ai::context::AiRequestContext;
use app::ai::result::AiAssistantResult;
use app::ai::tools;
use app::models::User;
use laravel::testing::prelude::*;

async fn tool_names(assistant: KoelAssistant, user: &User) -> laravel::Result<Vec<String>> {
    let context = Arc::new(AiRequestContext::new(user.clone()));
    let result = Arc::new(AiAssistantResult::new());

    Ok(assistant
        .tools(&context, &result)
        .iter()
        .map(|tool| tool.name().to_owned())
        .collect())
}

/// The tools the full list holds without a disabled feature's: what the assistant offers when
/// only that feature is off.
async fn expected_tool_names(
    keep_radio: bool,
    keep_podcasts: bool,
    user: &User,
) -> laravel::Result<Vec<String>> {
    let context = Arc::new(AiRequestContext::new(user.clone()));
    let result = Arc::new(AiAssistantResult::new());

    Ok(tools::all(&context, &result)
        .into_iter()
        .filter(|tool| {
            !(RADIO_TOOLS.contains(&tool.name()) && !keep_radio
                || PODCAST_TOOLS.contains(&tool.name()) && !keep_podcasts)
        })
        .map(|tool| tool.name().to_owned())
        .collect())
}

#[laravel::test]
async fn leave_out_radio_when_it_is_turned_off(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let assistant = KoelAssistant::new(false, true);
    let names = tool_names(assistant, &user).await?;

    assert!(!names.contains(&"AddRadioStation".to_owned()));
    assert!(!names.contains(&"PlayRadioStation".to_owned()));
    assert_eq!(names, expected_tool_names(false, true, &user).await?);
    assert!(!assistant.instructions().contains("radio"));
    assert_eq!(
        assistant.instructions(),
        fixture("instructions-false-true.txt"),
        "matches what PHP renders with the radio off"
    );

    Ok(())
}

#[laravel::test]
async fn leave_out_podcasts_when_they_are_turned_off(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let assistant = KoelAssistant::new(true, false);
    let names = tool_names(assistant, &user).await?;

    assert!(!names.contains(&"SubscribeToPodcast".to_owned()));
    assert!(!names.contains(&"PlayLatestPodcastEpisode".to_owned()));
    assert!(!names.contains(&"ResumePodcast".to_owned()));
    assert_eq!(names, expected_tool_names(true, false, &user).await?);
    assert!(!assistant.instructions().contains("podcast"));
    assert_eq!(
        assistant.instructions(),
        fixture("instructions-true-false.txt"),
        "matches what PHP renders with podcasts off"
    );

    Ok(())
}

/// The instructions match what PHP renders for every combination of the two feature switches
/// (the fixtures are PHP's `new KoelAssistant(radioEnabled: .., podcastsEnabled: ..)` output).
#[laravel::test]
async fn instructions_match_php_for_every_feature_combination(_: Application) -> laravel::Result<()> {
    for (radio, podcasts) in [(true, true), (true, false), (false, true), (false, false)] {
        let assistant = KoelAssistant::new(radio, podcasts);
        let name = format!("instructions-{radio}-{podcasts}.txt");

        assert_eq!(assistant.instructions(), fixture(&name), "{name}");
    }

    Ok(())
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/koel_assistant").join(name),
    )
    .expect("fixture")
}
