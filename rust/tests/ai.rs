//! The AI gateway core (laravel/ai's text generation): the tool loop against the fake gateway, and
//! the chat/completions labs against the exchanges PHP recorded in
//! tests/fixtures/ai/chat-completions/ (scripts/ai-fixtures/record.php).

use std::sync::{Arc, Mutex};

use app::ai::fake::FakeGateway;
use app::ai::{Agent, AiError, GatewayResponse, Lab, Message, Provider, ProviderTool, TextGateway, Tool, ToolCall};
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

/// record.php's `FixtureAgent`: instructions, a previous turn with a tool call, two tools, and
/// `#[Temperature(0)]`.
fn fixture_agent(lookup: Arc<LookupArtist>) -> Agent {
    Agent {
        messages: vec![
            Message::User("What time is it?".into()),
            Message::Assistant {
                content: String::new(),
                tool_calls: vec![ToolCall::new("call_0", "GetTime", json!([]))],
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

fn fixture(lab: Lab) -> Value {
    let path = format!(
        "{}/../tests/fixtures/ai/chat-completions/{}.json",
        env!("CARGO_MANIFEST_DIR"),
        lab.value()
    );

    serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap()
}

const CHAT_COMPLETIONS_LABS: [Lab; 4] = [Lab::DeepSeek, Lab::Groq, Lab::Mistral, Lab::OpenRouter];

#[laravel::test]
async fn chat_completions_labs_send_what_php_sends(_app: Application) {
    for lab in CHAT_COMPLETIONS_LABS {
        let fixture = fixture(lab);
        let exchange = fixture["exchange"].as_array().unwrap();
        let mut answers = client::sequence();
        for step in exchange {
            answers = answers.push(step["response"].clone());
        }
        let http = client::fake().with("*", answers).prevent_stray_requests();
        let lookup = Arc::new(LookupArtist::default());
        let provider = Provider::new(lab, lab.value(), fixture["key"].as_str().unwrap());

        let response = fixture_agent(Arc::clone(&lookup))
            .prompt(&provider, fixture["prompt"].as_str().unwrap())
            .await
            .unwrap();

        let sent = http.sent();
        assert_eq!(sent.len(), exchange.len(), "{lab:?}");

        for (request, step) in sent.iter().zip(exchange) {
            let expected = &step["request"];
            assert_eq!(*request.method(), Method::POST);
            assert_eq!(request.url(), expected["url"], "{lab:?}");
            assert_eq!(
                request.header("authorization"),
                expected["headers"]["authorization"].as_str()
            );
            assert_eq!(request.header("content-type"), Some("application/json"));
            assert_eq!(request.header("accept"), None);
            assert_eq!(request.json::<Value>().unwrap(), expected["body"], "{lab:?}");
        }

        assert_eq!(response.text, fixture["text"], "{lab:?}");
        assert_eq!(response.meta.model, fixture["model"]);
        let results: Vec<Value> = response
            .tool_results()
            .map(|result| json!({ "id": result.id, "name": result.name, "arguments": result.arguments, "result": result.result }))
            .collect();
        assert_eq!(Value::from(results), fixture["tool_results"], "{lab:?}");
        assert_eq!(
            *lookup.calls.lock().unwrap(),
            [json!({ "artist": "Sigur Rós / Jónsi", "limit": 3 })]
        );
    }
}

/// With two tools the loop stops after round(2 * 1.5) = 3 requests, though the model still asks
/// for tools, and answers with the last step's (empty) text.
#[laravel::test]
async fn chat_completions_labs_stop_at_the_step_cap_as_php_does(_app: Application) {
    for lab in CHAT_COMPLETIONS_LABS {
        let fixture = fixture(lab);
        let http = client::fake().with("*", fixture["exchange"][0]["response"].clone());
        let provider = Provider::new(lab, lab.value(), "key");

        let response = fixture_agent(Arc::default()).prompt(&provider, "Loop").await.unwrap();

        http.assert_sent_count(fixture["step_cap"]["requests"].as_u64().unwrap() as usize);
        assert_eq!(
            response.steps.len(),
            fixture["step_cap"]["steps"].as_u64().unwrap() as usize
        );
        assert_eq!(response.text, fixture["step_cap"]["text"]);
    }
}

#[laravel::test]
async fn chat_completions_labs_refuse_web_search_as_php_does(_app: Application) {
    for lab in CHAT_COMPLETIONS_LABS {
        let http = client::fake();
        let agent = Agent {
            provider_tools: vec![ProviderTool::WebSearch],
            ..fixture_agent(Arc::default())
        };

        let error = agent
            .prompt(&Provider::new(lab, "p", "key"), "Lyrics?")
            .await
            .unwrap_err();

        assert_eq!(error.to_string(), fixture(lab)["web_search_error"]["message"]);
        assert!(
            error.downcast_ref::<AiError>().is_none(),
            "PHP throws a RuntimeException"
        );
        http.assert_nothing_sent();
    }
}

#[laravel::test]
async fn lab_errors_become_ai_errors(_app: Application) {
    let provider = Provider::new(Lab::OpenRouter, "organization-1", "key");
    let cases = [
        (
            client::response().status(429).json(json!({})),
            "Application rate limited by AI provider [organization-1].",
        ),
        (
            client::response().status(402).json(json!({})),
            "AI provider [organization-1] has insufficient credits or quota.",
        ),
        (
            client::response().json(json!({ "error": { "code": 400, "message": "Bad tools" } })),
            "OpenRouter Error: [400] Bad tools",
        ),
        (
            client::response().body("not json"),
            "OpenRouter Error: [unknown] Unknown OpenRouter error.",
        ),
    ];

    for (answer, message) in cases {
        let _http = client::fake().with("*", answer);

        let error = Agent::new("Hi").prompt(&provider, "Hello").await.unwrap_err();

        assert_eq!(
            error.downcast_ref::<AiError>().map(|error| error.0.as_str()),
            Some(message)
        );
    }

    // Other failed responses aren't AI errors, as PHP's RequestException isn't an AiException.
    let _http = client::fake().with("*", 401);
    let error = Agent::new("Hi").prompt(&provider, "Hello").await.unwrap_err();
    assert!(error.downcast_ref::<AiError>().is_none());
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
