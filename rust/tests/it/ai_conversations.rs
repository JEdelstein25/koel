//! The AI assistant's conversation memory (laravel/ai's `DatabaseConversationStore` and
//! `RememberConversation`): the rows Rust writes, what a continued conversation sends, titles, and
//! PHP and Rust continuing each other's conversations (tests/fixtures/ai_conversations/legacy.php).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use app::ai::conversations::Conversation;
use app::ai::fake::FakeGateway;
use app::ai::{
    Agent, GatewayRequest, GatewayResponse, Lab, Message, Provider, TextGateway, Tool, ToolCall, UrlCitation, Usage,
};
use app::models::{AgentConversation, AgentConversationMessage};
use app::testing::SharedDatabase;
use async_trait::async_trait;
use laravel::db;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const KOEL_ASSISTANT: &str = "App\\Ai\\Agents\\KoelAssistant";
const TITLE_INSTRUCTIONS: &str = "Generate a concise 3-5 word title for a conversation that starts with the following message. Respond with only the title, no quotes or punctuation.";

struct GetCurrentSong;

#[async_trait]
impl Tool for GetCurrentSong {
    fn name(&self) -> &str {
        "GetCurrentSong"
    }

    fn description(&self) -> String {
        "Get what is currently playing.".into()
    }

    async fn handle(&self, _: &Value) -> laravel::Result<String> {
        Ok("Nothing is currently playing.".into())
    }
}

struct PlaySongs;

#[async_trait]
impl Tool for PlaySongs {
    fn name(&self) -> &str {
        "PlaySongs"
    }

    fn description(&self) -> String {
        "Play songs matching a query.".into()
    }

    async fn handle(&self, _: &Value) -> laravel::Result<String> {
        Ok("Queued 3 songs: Glósóli / Hoppípolla".into())
    }
}

fn agent() -> Agent {
    Agent {
        tools: vec![Arc::new(GetCurrentSong), Arc::new(PlaySongs)],
        temperature: Some(0.0),
        ..Agent::new("You are Koel Assistant.")
    }
}

fn provider() -> Provider {
    Provider::new(Lab::OpenAi, "organization-1", "sk-test")
}

fn fake(app: &Application, responses: impl IntoIterator<Item = GatewayResponse>) -> Arc<FakeGateway> {
    let gateway = Arc::new(FakeGateway::new(responses));
    app.swap_as(Arc::clone(&gateway) as Arc<dyn TextGateway>);
    gateway
}

/// A prompt with two tool calls (one without arguments, one with non-ASCII, a slash and an empty
/// object), the answer, and the title.
fn rust_steps() -> [GatewayResponse; 3] {
    [
        GatewayResponse {
            usage: Usage {
                prompt_tokens: 10,
                completion_tokens: 5,
                ..Usage::default()
            },
            model: "gpt-5.4-nano".into(),
            ..GatewayResponse::tool_calls([
                // An OpenAI call keeps the reasoning item it came with.
                ToolCall {
                    reasoning_id: Some("rs_1".into()),
                    reasoning_summary: Some(json!([{ "type": "summary_text", "text": "Find the song." }])),
                    ..ToolCall::new("call_1", "GetCurrentSong", json!([]))
                },
                ToolCall::new(
                    "call_2",
                    "PlaySongs",
                    json!({ "query": "Sigur Rós / Takk", "filters": {} }),
                ),
            ])
        },
        GatewayResponse {
            usage: Usage {
                prompt_tokens: 20,
                completion_tokens: 7,
                reasoning_tokens: 3,
                ..Usage::default()
            },
            model: "gpt-5.4-nano-2026".into(),
            citations: vec![UrlCitation::new("https://band.example/", Some("Sigur Rós".into()))],
            ..GatewayResponse::text("Playing Takk… by Sigur Rós.")
        },
        GatewayResponse::text("Sigur Rós Takk Request"),
    ]
}

const RUST_PROMPT: &str = "Play Takk / by Sigur Rós";

/// The messages, as legacy.php's `serialize_messages` writes PHP's.
fn serialize(messages: &[Message]) -> Value {
    messages
        .iter()
        .map(|message| match message {
            Message::User(content) => json!({ "type": "user", "content": content }),
            Message::Assistant { content, tool_calls, .. } => json!({
                "type": "assistant",
                "content": content,
                "tool_calls": tool_calls
                    .iter()
                    .map(|call| json!({ "id": call.id, "name": call.name, "arguments": call.arguments, "result_id": call.result_id }))
                    .collect::<Vec<_>>(),
            }),
            Message::ToolResults(results) => json!({
                "type": "tool_results",
                "tool_results": results
                    .iter()
                    .map(|result| json!({
                        "id": result.id,
                        "name": result.name,
                        "arguments": result.arguments,
                        "result": result.result,
                        "result_id": result.result_id,
                    }))
                    .collect::<Vec<_>>(),
            }),
        })
        .collect()
}

/// What the Rust prompt above leaves stored: the tool calls and results join the answer's message.
fn rust_prompt_messages() -> Value {
    json!([
        { "type": "user", "content": RUST_PROMPT },
        {
            "type": "assistant",
            "content": "Playing Takk… by Sigur Rós.",
            "tool_calls": [
                { "id": "call_1", "name": "GetCurrentSong", "arguments": [], "result_id": "call_1" },
                { "id": "call_2", "name": "PlaySongs", "arguments": { "query": "Sigur Rós / Takk", "filters": [] }, "result_id": "call_2" },
            ],
        },
        {
            "type": "tool_results",
            "tool_results": [
                { "id": "call_1", "name": "GetCurrentSong", "arguments": [], "result": "Nothing is currently playing.", "result_id": "call_1" },
                { "id": "call_2", "name": "PlaySongs", "arguments": { "query": "Sigur Rós / Takk", "filters": [] }, "result": "Queued 3 songs: Glósóli / Hoppípolla", "result_id": "call_2" },
            ],
        },
    ])
}

async fn messages_of(id: &str) -> laravel::Result<Vec<AgentConversationMessage>> {
    let id = id.to_owned();
    AgentConversationMessage::query()
        .filter(AgentConversationMessage::conversation_id.eq(app::models::UuidKey::new(id)))
        .order_by(AgentConversationMessage::id)
        .get()
        .await
}

#[laravel::test]
async fn a_conversation_stores_and_reloads_rows_as_laravel_ai_does(app: Application) -> laravel::Result<()> {
    let gateway = fake(&app, rust_steps());
    let mut conversation = Conversation::start(KOEL_ASSISTANT, 7);

    let response = conversation.prompt(&agent(), &provider(), RUST_PROMPT).await?;
    assert_eq!(response.text, "Playing Takk… by Sigur Rós.");

    // The title comes from one more request to the cheapest model, with the prompt alone.
    let requests = gateway.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[2].instructions, TITLE_INSTRUCTIONS);
    assert_eq!(requests[2].messages, [Message::User(RUST_PROMPT.into())]);
    assert_eq!(requests[2].model, "gpt-5.4-nano");
    assert!(requests[2].tools.is_empty());
    assert_eq!(requests[2].temperature, None);

    let id = conversation
        .id()
        .expect("the prompt stored the conversation")
        .to_owned();
    let stored = AgentConversation::query()
        .filter(AgentConversation::id.eq(app::models::UuidKey::new(&id)))
        .first()
        .await?
        .unwrap();
    assert_eq!(stored.title, "Sigur Rós Takk Request");
    assert_eq!(stored.user_id, Some(7));
    assert_eq!(id.len(), 36);
    assert_eq!(&id[14..15], "7", "a version 7 UUID: {id}");

    let rows = messages_of(&id).await?;
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows.iter()
            .map(|row| (row.role.as_str(), row.user_id, row.agent.as_str(), row.content.as_str()))
            .collect::<Vec<_>>(),
        [
            ("user", Some(7), KOEL_ASSISTANT, RUST_PROMPT),
            ("assistant", Some(7), KOEL_ASSISTANT, "Playing Takk… by Sigur Rós."),
        ]
    );
    assert!(
        rows.iter()
            .all(|row| row.created.is_some() && row.created == row.updated)
    );
    assert_eq!(stored.updated, rows[1].updated);

    // The JSON columns hold exactly what PHP's json_encode writes.
    let (user_row, assistant_row) = (rows[0].id.to_string(), rows[1].id.to_string());
    let columns = |row: String| async move {
        Ok::<_, laravel::Error>(
            [
                db::query!("SELECT attachments FROM agent_conversation_messages WHERE id = {row}")
                    .scalar::<String>()
                    .await?,
                db::query!("SELECT tool_calls FROM agent_conversation_messages WHERE id = {row}")
                    .scalar::<String>()
                    .await?,
                db::query!("SELECT tool_results FROM agent_conversation_messages WHERE id = {row}")
                    .scalar::<String>()
                    .await?,
                db::query!("SELECT m.usage FROM agent_conversation_messages m WHERE m.id = {row}")
                    .scalar::<String>()
                    .await?,
                db::query!("SELECT meta FROM agent_conversation_messages WHERE id = {row}")
                    .scalar::<String>()
                    .await?,
            ]
            .map(Option::unwrap),
        )
    };
    assert_eq!(columns(user_row).await?, ["[]"; 5]);
    assert_eq!(
        columns(assistant_row).await?,
        [
            "[]",
            r#"[{"id":"call_1","name":"GetCurrentSong","arguments":[],"result_id":"call_1","reasoning_id":"rs_1","reasoning_summary":[{"type":"summary_text","text":"Find the song."}]},{"id":"call_2","name":"PlaySongs","arguments":{"query":"Sigur R\u00f3s \/ Takk","filters":[]},"result_id":"call_2","reasoning_id":null,"reasoning_summary":null}]"#,
            r#"[{"id":"call_1","name":"GetCurrentSong","arguments":[],"result":"Nothing is currently playing.","result_id":"call_1"},{"id":"call_2","name":"PlaySongs","arguments":{"query":"Sigur R\u00f3s \/ Takk","filters":[]},"result":"Queued 3 songs: Gl\u00f3s\u00f3li \/ Hopp\u00edpolla","result_id":"call_2"}]"#,
            r#"{"prompt_tokens":30,"completion_tokens":12,"cache_write_input_tokens":0,"cache_read_input_tokens":0,"reasoning_tokens":3}"#,
            r#"{"provider":"organization-1","model":"gpt-5.4-nano-2026","citations":[{"url":"https:\/\/band.example\/","title":"Sigur R\u00f3s","start_index":null,"end_index":null}]}"#,
        ]
    );

    // Continuing sends the stored messages before the prompt, and asks for no title.
    let gateway = fake(&app, [GatewayResponse::text("Next up: Hoppípolla.")]);
    let mut continued = Conversation::resume(KOEL_ASSISTANT, 7, &id).await?;
    assert_eq!(continued.id(), Some(id.as_str()));
    continued.prompt(&agent(), &provider(), "And then?").await?;

    let requests = gateway.requests();
    assert_eq!(requests.len(), 1);
    let mut expected = rust_prompt_messages();
    expected
        .as_array_mut()
        .unwrap()
        .push(json!({ "type": "user", "content": "And then?" }));
    assert_eq!(serialize(&requests[0].messages), expected);
    // The reasoning goes back with the call, as the Responses and Anthropic gateways send it.
    assert!(matches!(
        &requests[0].messages[1],
        Message::Assistant { tool_calls, .. }
            if tool_calls[0].reasoning_id.as_deref() == Some("rs_1")
                && tool_calls[0].reasoning_summary == Some(json!([{ "type": "summary_text", "text": "Find the song." }]))
                && tool_calls[1].reasoning_id.is_none()
                && tool_calls[1].reasoning_summary.is_none()
    ));
    assert_eq!(messages_of(&id).await?.len(), 4);
    assert_eq!(continued.id(), Some(id.as_str()));

    Ok(())
}

/// PHP continues any conversation ID it is given; Rust loads only the caller's own (#8).
#[laravel::test]
async fn another_users_or_an_unknown_conversation_starts_a_new_one(app: Application) -> laravel::Result<()> {
    fake(&app, rust_steps());
    let mut theirs = Conversation::start(KOEL_ASSISTANT, 7);
    theirs.prompt(&agent(), &provider(), RUST_PROMPT).await?;
    let their_id = theirs.id().unwrap().to_owned();

    for id in [their_id.as_str(), "019ad5c0-0000-7000-8000-000000000000"] {
        let gateway = fake(
            &app,
            [GatewayResponse::text("Hello."), GatewayResponse::text("Greeting")],
        );
        let mut mine = Conversation::resume(KOEL_ASSISTANT, 8, id).await?;
        assert_eq!(mine.id(), None);

        mine.prompt(&agent(), &provider(), "Hi").await?;

        let requests = gateway.requests();
        assert_eq!(requests[0].messages, [Message::User("Hi".into())]);
        assert_eq!(requests.len(), 2, "a new conversation gets a title");
        let my_id = mine.id().unwrap().to_owned();
        assert_ne!(my_id, id);
        let rows = messages_of(&my_id).await?;
        assert!(rows.iter().all(|row| row.user_id == Some(8)));
        assert_eq!(rows.len(), 2);
    }

    assert_eq!(
        messages_of(&their_id).await?.len(),
        2,
        "their conversation is untouched"
    );

    Ok(())
}

/// Answers prompts, and fails the title request.
struct FailingTitles;

#[async_trait]
impl TextGateway for FailingTitles {
    async fn generate(&self, request: &GatewayRequest<'_>) -> laravel::Result<GatewayResponse> {
        if request.instructions == TITLE_INSTRUCTIONS {
            return Err(app::ai::AiError::overloaded("organization-1").into());
        }

        Ok(GatewayResponse::text("Sure."))
    }
}

const LONG_PROMPT: &str = "Play something mellow from Sigur Rós for a rainy afternoon, then something by Jónsi, and after that anything you think fits the mood";

async fn title_after(prompt: &str) -> laravel::Result<String> {
    let mut conversation = Conversation::start(KOEL_ASSISTANT, 7);
    conversation.prompt(&agent(), &provider(), prompt).await?;
    let id = conversation.id().unwrap().to_owned();

    Ok(AgentConversation::query()
        .filter(AgentConversation::id.eq(app::models::UuidKey::new(id)))
        .first()
        .await?
        .unwrap()
        .title)
}

#[laravel::test]
async fn titles_are_cut_as_php_cuts_them(app: Application) -> laravel::Result<()> {
    // A failed title request falls back to the prompt cut to 100 characters at a word.
    app.swap_as(Arc::new(FailingTitles) as Arc<dyn TextGateway>);
    assert_eq!(
        title_after(LONG_PROMPT).await?,
        "Play something mellow from Sigur Rós for a rainy afternoon, then something by Jónsi, and after..."
    );

    // A generated title is cut to 100 characters, words or not.
    let long_title = "Mellow ".repeat(20);
    fake(
        &app,
        [
            GatewayResponse::text("Sure."),
            GatewayResponse::text(long_title.clone()),
        ],
    );
    assert_eq!(title_after("Hi").await?, format!("{}...", long_title[..100].trim_end()));

    // The title request gets the prompt cut to 500 characters, words or not.
    let huge = "words ".repeat(100);
    let gateway = fake(&app, [GatewayResponse::text("Sure."), GatewayResponse::text("Words")]);
    title_after(&huge).await?;
    assert_eq!(
        gateway.requests()[1].messages,
        [Message::User(format!("{}...", &huge[..500]))]
    );

    Ok(())
}

fn without_generated_titles() -> Application {
    app::testing::configure()
        .with_env("AI_CONVERSATIONS_GENERATE_TITLE", "false")
        .create()
}

#[laravel::test(app = without_generated_titles)]
async fn without_generated_titles_the_title_is_the_prompt_cut_to_50(app: Application) -> laravel::Result<()> {
    let gateway = fake(&app, [GatewayResponse::text("Sure.")]);

    assert_eq!(
        title_after(LONG_PROMPT).await?,
        "Play something mellow from Sigur Rós for a rainy..."
    );
    assert_eq!(gateway.requests().len(), 1, "no title request");

    Ok(())
}

fn legacy_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ai_conversations/legacy.php")
}

fn php_json(shared: &SharedDatabase, args: &[&str]) -> Value {
    serde_json::from_str(&shared.php(&legacy_script(), args, "")).unwrap()
}

async fn user_ids() -> laravel::Result<Vec<i64>> {
    // The fixture has two users.
    let first = db::query!("SELECT MIN(id) FROM users").scalar::<i64>().await?.unwrap();
    let last = db::query!("SELECT MAX(id) FROM users").scalar::<i64>().await?.unwrap();
    Ok(vec![first, last])
}

#[laravel::test]
async fn php_continues_a_conversation_rust_wrote(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_ai_conversations_rust_wrote") else {
        return Ok(());
    };

    let rust = shared.app();
    let (user, id) = rust
        .scope(async || {
            let user = user_ids().await?[0];
            fake(&rust, rust_steps());
            let mut conversation = Conversation::start(KOEL_ASSISTANT, user);
            conversation.prompt(&agent(), &provider(), RUST_PROMPT).await?;
            Ok::<_, laravel::Error>((user, conversation.id().unwrap().to_owned()))
        })
        .await?;

    // PHP's agent sends what Rust stored, then appends its own turn.
    let continued = php_json(&shared, &["continue", &id, &user.to_string()]);
    assert_eq!(continued["loaded"], rust_prompt_messages());
    assert_eq!(continued["conversation_id"], id);

    let php = php_json(&shared, &["load", &id]);
    assert_eq!(php["reencoded"], true, "Rust's rows are what json_encode writes");
    assert_eq!(php["title"], "Sigur Rós Takk Request");
    assert_eq!(php["rows"].as_array().unwrap().len(), 4);

    // Both apps load the same four rows the same way.
    let rust = shared
        .app()
        .scope(async || Conversation::resume(KOEL_ASSISTANT, user, &id).await?.messages().await)
        .await?;
    assert_eq!(serialize(&rust), php["messages"]);
    let mut expected = rust_prompt_messages();
    expected.as_array_mut().unwrap().extend([
        json!({ "type": "user", "content": "And after that, from PHP?" }),
        json!({ "type": "assistant", "content": "PHP picks it up from here.", "tool_calls": [] }),
    ]);
    assert_eq!(serialize(&rust), expected);

    Ok(())
}

#[laravel::test]
async fn rust_continues_a_conversation_php_wrote(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_ai_conversations_php_wrote") else {
        return Ok(());
    };
    let users = shared.app().scope(user_ids).await?;
    let (owner, other) = (users[0], users[1]);

    let written = php_json(&shared, &["write", &owner.to_string()]);
    let id = written["conversation_id"].as_str().unwrap().to_owned();
    let php_wrote = json!([
        { "type": "user", "content": "What's playing / right now?" },
        {
            "type": "assistant",
            "content": "Nothing is playing — want some Sigur Rós / Jónsi?",
            "tool_calls": [{ "id": "call_php_1", "name": "GetCurrentSong", "arguments": [], "result_id": "call_php_1" }],
        },
        {
            "type": "tool_results",
            "tool_results": [{ "id": "call_php_1", "name": "GetCurrentSong", "arguments": [], "result": "Nothing is currently playing.", "result_id": "call_php_1" }],
        },
    ]);
    assert_eq!(php_json(&shared, &["load", &id])["messages"], php_wrote);

    let rust = shared.app();
    let (sent, other_id) = rust
        .scope(async || {
            // Rust sends what PHP stored, then appends its own turn.
            let gateway = fake(&rust, [GatewayResponse::text("Rust picks it up from here.")]);
            let mut conversation = Conversation::resume(KOEL_ASSISTANT, owner, &id).await?;
            conversation
                .prompt(&agent(), &provider(), "And after that, from Rust?")
                .await?;
            assert_eq!(conversation.id(), Some(id.as_str()));
            let sent = serialize(&gateway.requests()[0].messages);

            // The other user's attempt starts a conversation of their own.
            fake(
                &rust,
                [GatewayResponse::text("Hello."), GatewayResponse::text("Greeting")],
            );
            let mut theirs = Conversation::resume(KOEL_ASSISTANT, other, &id).await?;
            theirs.prompt(&agent(), &provider(), "Hi").await?;

            Ok::<_, laravel::Error>((sent, theirs.id().unwrap().to_owned()))
        })
        .await?;
    let mut expected = php_wrote.clone();
    expected
        .as_array_mut()
        .unwrap()
        .push(json!({ "type": "user", "content": "And after that, from Rust?" }));
    assert_eq!(sent, expected);

    // Both apps load the same four rows the same way, and PHP finds Rust's rows well-formed.
    let php = php_json(&shared, &["load", &id]);
    assert_eq!(php["reencoded"], true);
    assert_eq!(php["title"], "Current Song Question");
    let rust = shared
        .app()
        .scope(async || Conversation::resume(KOEL_ASSISTANT, owner, &id).await?.messages().await)
        .await?;
    assert_eq!(serialize(&rust), php["messages"]);
    let mut expected = php_wrote;
    expected.as_array_mut().unwrap().extend([
        json!({ "type": "user", "content": "And after that, from Rust?" }),
        json!({ "type": "assistant", "content": "Rust picks it up from here.", "tool_calls": [] }),
    ]);
    assert_eq!(serialize(&rust), expected);
    assert_eq!(
        php["rows"],
        json!([
            { "role": "user", "user_id": owner, "agent": KOEL_ASSISTANT },
            { "role": "assistant", "user_id": owner, "agent": KOEL_ASSISTANT },
            { "role": "user", "user_id": owner, "agent": KOEL_ASSISTANT },
            { "role": "assistant", "user_id": owner, "agent": KOEL_ASSISTANT },
        ])
    );

    let theirs = php_json(&shared, &["load", &other_id]);
    assert_eq!(theirs["title"], "Greeting");
    assert_eq!(
        theirs["messages"],
        json!([
            { "type": "user", "content": "Hi" },
            { "type": "assistant", "content": "Hello.", "tool_calls": [] },
        ])
    );

    Ok(())
}
