//! The AI gateway (laravel/ai's text generation): the tool loop against the fake gateway, and each
//! lab's gateway against the exchanges PHP recorded in tests/fixtures/ai/<api>/<lab>.json
//! (scripts/ai-fixtures/record.php).

use std::sync::{Arc, Mutex};

use app::ai::fake::FakeGateway;
use app::ai::{
    Agent, AiError, GatewayResponse, Lab, Message, Provider, ProviderTool, TextGateway, TextResponse, Tool, ToolCall,
};
use async_trait::async_trait;
use laravel::http::Method;
use laravel::http::client;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

/// The fixture agent's `LookupArtist` tool, which also records the arguments it gets.
#[derive(Default)]
struct LookupArtist {
    calls: Mutex<Vec<Value>>,
}

#[async_trait]
impl Tool for LookupArtist {
    fn name(&self) -> &str {
        "LookupArtist"
    }

    fn description(&self) -> String {
        r#"Look up an artist in the library. Use it for "who is" questions."#.into()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "artist": { "type": "string", "description": "The artist name, such as AC/DC" },
                "limit": { "type": "integer", "description": "How many albums to list", "minimum": 1, "maximum": 10 },
            },
            "required": ["artist"],
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        self.calls.lock().unwrap().push(arguments.clone());
        let artist = arguments["artist"].as_str().unwrap_or_default();

        Ok(format!(r#"Artist: {artist} — "albums": {}"#, arguments["limit"]))
    }
}

struct GetTime;

#[async_trait]
impl Tool for GetTime {
    fn name(&self) -> &str {
        "GetTime"
    }

    fn description(&self) -> String {
        "Tell the current time.".into()
    }

    async fn handle(&self, _arguments: &Value) -> laravel::Result<String> {
        Ok("12:00".into())
    }
}

/// record.php's `FixtureAgent`: instructions, a previous turn with a tool call that kept the
/// reasoning it came with, two tools, and `#[Temperature(0)]`.
fn fixture_agent(lookup: Arc<LookupArtist>) -> Agent {
    Agent {
        messages: vec![
            Message::User("What time is it?".into()),
            Message::Assistant {
                content: String::new(),
                tool_calls: vec![ToolCall {
                    reasoning_id: Some("rs_0".into()),
                    reasoning_summary: Some(json!([{ "type": "summary_text", "text": "Check the clock." }])),
                    ..ToolCall::new("call_0", "GetTime", json!([]))
                }],
                provider_content: Default::default(),
            },
            Message::ToolResults(vec![app::ai::ToolResult {
                id: "call_0".into(),
                name: "GetTime".into(),
                arguments: json!([]),
                result: "11:00".into(),
                result_id: Some("call_0".into()),
            }]),
            Message::assistant("It is 11:00."),
        ],
        tools: vec![lookup, Arc::new(GetTime)],
        temperature: Some(0.0),
        ..Agent::new("You are a test assistant.\nAnswer in Markdown.")
    }
}

fn web_search_agent() -> Agent {
    Agent {
        provider_tools: vec![ProviderTool::WebSearch],
        ..fixture_agent(Arc::default())
    }
}

const CHAT_COMPLETIONS_LABS: [Lab; 4] = [Lab::DeepSeek, Lab::Groq, Lab::Mistral, Lab::OpenRouter];

fn fixture(lab: Lab) -> Value {
    let api = match lab {
        Lab::OpenAi | Lab::Xai => "responses",
        Lab::Anthropic => "anthropic",
        Lab::Gemini => "gemini",
        _ => "chat-completions",
    };
    let path = format!(
        "{}/../tests/fixtures/ai/{api}/{}.json",
        env!("CARGO_MANIFEST_DIR"),
        lab.value()
    );

    serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap()
}

fn provider(lab: Lab) -> Provider {
    Provider::new(lab, lab.value(), format!("test-key-{}", lab.value()))
}

/// Gemini makes up a UUIDv7 for a call without an ID; both sides' differ.
fn mask_uuids(value: Value) -> Value {
    match value {
        Value::String(text)
            if text.len() == 36
                && text.char_indices().all(|(i, c)| {
                    if [8, 13, 18, 23].contains(&i) {
                        c == '-'
                    } else {
                        c.is_ascii_hexdigit()
                    }
                })
                && text.as_bytes()[14] == b'7' =>
        {
            "<uuid7>".into()
        }
        Value::Array(items) => items.into_iter().map(mask_uuids).collect(),
        Value::Object(fields) => fields.into_iter().map(|(key, item)| (key, mask_uuids(item))).collect(),
        other => other,
    }
}

/// Prompt the agent against the recorded answers and check each request against PHP's.
async fn replay(lab: Lab, agent: Agent, prompt: &str, exchange: &Value) -> TextResponse {
    let exchange = exchange.as_array().unwrap();
    let mut answers = client::sequence();
    for step in exchange {
        answers = answers.push(step["response"].clone());
    }
    let http = client::fake().with("*", answers).prevent_stray_requests();

    let response = agent.prompt(&provider(lab), prompt).await.unwrap();

    let sent = http.sent();
    assert_eq!(sent.len(), exchange.len(), "{lab:?}: requests");

    for (index, (request, step)) in sent.iter().zip(exchange).enumerate() {
        let expected = &step["request"];
        assert_eq!(*request.method(), Method::POST);
        assert_eq!(request.url(), expected["url"], "{lab:?}");

        for (name, value) in expected["headers"].as_object().unwrap() {
            assert_eq!(request.header(name), value.as_str(), "{lab:?}: header {name}");
        }

        assert_eq!(
            mask_uuids(request.json::<Value>().unwrap()),
            mask_uuids(expected["body"].clone()),
            "{lab:?}: request {index}"
        );
    }

    response
}

/// What the conversation store keeps of the response, as PHP serializes it.
fn assert_outcome(lab: Lab, response: &TextResponse, expected: &Value) {
    let tool_calls: Vec<Value> = response
        .tool_calls()
        .map(|call| {
            json!({
                "id": call.id,
                "name": call.name,
                "arguments": call.arguments,
                "result_id": call.result_id,
                "reasoning_id": call.reasoning_id,
                "reasoning_summary": call.reasoning_summary,
            })
        })
        .collect();
    let tool_results: Vec<Value> = response
        .tool_results()
        .map(|result| json!({ "id": result.id, "name": result.name, "arguments": result.arguments, "result": result.result }))
        .collect();

    assert_eq!(response.text, expected["text"], "{lab:?}: text");
    assert_eq!(
        mask_uuids(tool_calls.into()),
        mask_uuids(expected["tool_calls"].clone()),
        "{lab:?}"
    );
    assert_eq!(
        mask_uuids(tool_results.into()),
        mask_uuids(expected["tool_results"].clone()),
        "{lab:?}"
    );
    assert_eq!(
        serde_json::to_value(response.usage).unwrap(),
        expected["usage"],
        "{lab:?}: usage"
    );
    assert_eq!(
        serde_json::to_value(&response.meta).unwrap(),
        expected["meta"],
        "{lab:?}: meta"
    );
    assert_eq!(
        response.steps.len() as u64,
        expected["steps"].as_u64().unwrap(),
        "{lab:?}: steps"
    );
}

/// A tool-call answer then the final one, and a call to a tool the agent doesn't have, which
/// Gemini's loop stops at and the other labs answer with no results.
#[laravel::test]
async fn every_lab_sends_what_php_sends(_app: Application) {
    for lab in Lab::ALL {
        let fixture = fixture(lab);
        let lookup = Arc::new(LookupArtist::default());
        let prompt = fixture["prompt"].as_str().unwrap();

        let response = replay(lab, fixture_agent(Arc::clone(&lookup)), prompt, &fixture["exchange"]).await;

        assert_outcome(lab, &response, &fixture);
        assert_eq!(fixture["model"], response.meta.model, "{lab:?}");
        assert_eq!(
            *lookup.calls.lock().unwrap(),
            [json!({ "artist": "Sigur Rós / Jónsi", "limit": 3 })]
        );

        let unknown = &fixture["unknown_tool"];
        let response = replay(lab, fixture_agent(Arc::default()), prompt, &unknown["exchange"]).await;
        assert_outcome(lab, &response, unknown);
    }
}

/// With two tools the cap is round(2 * 1.5) = 3: three requests, though the model still asks for
/// tools, and four on Gemini.
#[laravel::test]
async fn every_lab_stops_at_the_step_cap_as_php_does(_app: Application) {
    for lab in Lab::ALL {
        let fixture = fixture(lab);
        let http = client::fake().with("*", fixture["exchange"][0]["response"].clone());

        let response = fixture_agent(Arc::default())
            .prompt(&provider(lab), "Loop")
            .await
            .unwrap();

        http.assert_sent_count(fixture["step_cap"]["requests"].as_u64().unwrap() as usize);
        assert_eq!(
            response.steps.len(),
            fixture["step_cap"]["steps"].as_u64().unwrap() as usize,
            "{lab:?}"
        );
        assert_eq!(response.text, fixture["step_cap"]["text"], "{lab:?}");
    }

    assert_eq!(fixture(Lab::Gemini)["step_cap"]["requests"], 4);
    assert_eq!(fixture(Lab::Anthropic)["step_cap"]["requests"], 3);
}

/// The assistant looks up lyrics with the WebSearch provider tool: OpenAI, Anthropic, and Gemini
/// send it, xAI leaves it out, and the chat/completions labs refuse it before sending anything.
#[laravel::test]
async fn web_search_reaches_openai_anthropic_and_gemini_only(_app: Application) {
    let web_search_tool = |tool: &Value| {
        tool["type"] == "web_search_preview"
            || tool["type"] == "web_search_20250305"
            || !tool["google_search"].is_null()
    };
    let mut searching = Vec::new();

    for lab in [Lab::OpenAi, Lab::Xai, Lab::Anthropic, Lab::Gemini] {
        let expected = &fixture(lab)["web_search"];
        let http_body_tools = expected["exchange"][0]["request"]["body"]["tools"].clone();

        let response = replay(
            lab,
            web_search_agent(),
            expected["prompt"].as_str().unwrap(),
            &expected["exchange"],
        )
        .await;

        assert_outcome(lab, &response, expected);
        if http_body_tools.as_array().unwrap().iter().any(web_search_tool) {
            searching.push(lab);
        }
    }

    assert_eq!(searching, [Lab::OpenAi, Lab::Anthropic, Lab::Gemini]);

    for lab in CHAT_COMPLETIONS_LABS {
        let http = client::fake();

        let error = web_search_agent().prompt(&provider(lab), "Lyrics?").await.unwrap_err();

        assert_eq!(error.to_string(), fixture(lab)["web_search_error"]["message"]);
        assert!(
            error.downcast_ref::<AiError>().is_none(),
            "PHP throws a RuntimeException"
        );
        http.assert_nothing_sent();
    }
}

/// A turn the server paused goes back as it came, until five steps.
#[laravel::test]
async fn anthropic_resumes_a_paused_turn_as_php_does(_app: Application) {
    let fixture = fixture(Lab::Anthropic);
    let paused = &fixture["pause_turn"];

    let response = replay(
        Lab::Anthropic,
        web_search_agent(),
        paused["prompt"].as_str().unwrap(),
        &paused["exchange"],
    )
    .await;

    assert_outcome(Lab::Anthropic, &response, paused);

    let http = client::fake().with("*", paused["exchange"][0]["response"].clone());
    let response = web_search_agent()
        .prompt(&provider(Lab::Anthropic), "Lyrics?")
        .await
        .unwrap();
    http.assert_sent_count(paused["cap"]["requests"].as_u64().unwrap() as usize);
    assert_eq!(response.steps.len() as u64, paused["cap"]["steps"].as_u64().unwrap());
}

/// Errors in a lab's answer and failed statuses raise what PHP raises: an `AiException` with the
/// same message, or another error (PHP's RequestException or TypeError).
#[laravel::test]
async fn lab_errors_match_php(_app: Application) {
    for lab in Lab::ALL {
        for case in fixture(lab)["errors"].as_array().unwrap() {
            let status = case["status"].as_u64().unwrap() as u16;
            let answer = match &case["body"] {
                Value::String(body) => client::response().status(status).body(body.clone()),
                body => client::response().status(status).json(body.clone()),
            };
            let _http = client::fake().with("*", answer);

            let error = fixture_agent(Arc::default())
                .prompt(&provider(lab), "Hello")
                .await
                .unwrap_err();

            let expected = &case["error"];
            assert_eq!(
                error.downcast_ref::<AiError>().map(|error| error.0.as_str()),
                expected["message"].as_str(),
                "{lab:?}: {case}"
            );
        }
    }
}

fn with_cheapest_groq_override() -> Application {
    app::testing::configure()
        .with_env("AI_PROVIDERS_GROQ_MODELS_TEXT_CHEAPEST", "llama-3.1-8b-instant")
        .create()
}

#[laravel::test(app = with_cheapest_groq_override)]
async fn the_fake_gateway_runs_a_two_step_tool_loop(app: Application) {
    let gateway = Arc::new(FakeGateway::new([
        GatewayResponse::tool_calls([
            ToolCall::new("call_1", "LookupArtist", json!({ "artist": "Björk" })),
            ToolCall::new("call_2", "Unknown", json!({})),
        ]),
        GatewayResponse::text("Björk is Icelandic."),
    ]));
    app.swap_as(Arc::clone(&gateway) as Arc<dyn TextGateway>);
    let lookup = Arc::new(LookupArtist::default());
    let agent = Agent {
        tools: vec![lookup.clone(), Arc::new(GetTime)],
        temperature: Some(0.0),
        ..Agent::new("Be brief.")
    };

    let response = agent
        .prompt(&Provider::new(Lab::Groq, "organization-7", "gsk-test"), "Who is Björk?")
        .await
        .unwrap();

    assert_eq!(response.text, "Björk is Icelandic.");
    assert_eq!(response.steps.len(), 2);
    assert_eq!(response.meta.provider, "organization-7");
    assert_eq!(*lookup.calls.lock().unwrap(), [json!({ "artist": "Björk" })]);
    // The call to a tool the agent doesn't have gets no result, as in laravel/ai.
    let results: Vec<_> = response.tool_results().map(|result| result.result.as_str()).collect();
    assert_eq!(results, [r#"Artist: Björk — "albums": null"#]);

    let requests = gateway.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].model, "llama-3.1-8b-instant");
    assert_eq!(requests[0].key, "gsk-test");
    assert_eq!(requests[0].instructions, "Be brief.");
    assert_eq!(requests[0].tools, ["LookupArtist", "GetTime"]);
    assert_eq!(requests[0].temperature, Some(0.0));
    assert_eq!(requests[0].messages, [Message::User("Who is Björk?".into())]);
    // The second step carries the answer with its tool calls, then their results.
    assert_eq!(requests[1].messages.len(), 3);
    assert!(matches!(&requests[1].messages[1], Message::Assistant { tool_calls, .. } if tool_calls.len() == 2));
    assert!(
        matches!(&requests[1].messages[2], Message::ToolResults(results) if results.len() == 1 && results[0].id == "call_1")
    );
    assert_eq!(
        response.messages,
        requests[1].messages[1..]
            .iter()
            .cloned()
            .chain([Message::assistant("Björk is Icelandic.")])
            .collect::<Vec<_>>()
    );
}

/// One tool caps the loop at round(1.5) = 2 steps; `max_steps` replaces the cap.
#[laravel::test]
async fn the_tool_loop_stops_at_the_step_cap(app: Application) {
    let call = || GatewayResponse::tool_calls([ToolCall::new("call", "GetTime", json!({}))]);
    let provider = Provider::new(Lab::DeepSeek, "p", "key");

    for (max_steps, expected) in [(None, 2), (Some(4), 4)] {
        let gateway = Arc::new(FakeGateway::new([call(), call(), call(), call(), call()]));
        app.swap_as(Arc::clone(&gateway) as Arc<dyn TextGateway>);
        let agent = Agent {
            tools: vec![Arc::new(GetTime)],
            max_steps,
            ..Agent::new("Loop.")
        };

        let response = agent.prompt(&provider, "Go").await.unwrap();

        assert_eq!(gateway.requests().len(), expected);
        assert_eq!(response.steps.len(), expected);
        assert_eq!(
            response.tool_results().count(),
            expected - 1,
            "the capped step runs no tools"
        );
        assert_eq!(gateway.requests()[0].model, "deepseek-chat");
    }
}
