//! Gemini's generateContent API, ported from laravel/ai v0.7.0's `src/Gateway/Gemini`
//! (BuildsTextRequests, CreatesGeminiClient, MapsMessages, MapsTools, and ParsesTextResponses) for
//! koel's use: no attachments, structured output, file search, web fetch, or streaming.
//! `tests/fixtures/ai/gemini/` holds what PHP sends.
//!
//! Each answer keeps its parts in `provider_content["parts"]`, and the next step of the same prompt
//! sends them back without the thoughts, keeping their thought signatures, as PHP does. A call
//! without an ID gets a UUIDv7, which its result answers. The answer's model is the one asked for,
//! as laravel/ai reports it.

use async_trait::async_trait;
use laravel::http::client;
use serde_json::{Map, Value, json};

use super::php::{arguments, filled, is_empty, object_schema, php_float, php_string};
use super::{
    AiError, FinishReason, GatewayRequest, GatewayResponse, Lab, Message, ProviderTool, TextGateway, Tool, ToolCall,
    ToolResult, UrlCitation, Usage,
};

pub struct Gemini;

impl Gemini {
    /// The request body for one step.
    pub fn body(request: &GatewayRequest<'_>) -> Value {
        let mut body = Map::new();
        body.insert("contents".into(), contents(request.messages).into());

        if filled(request.instructions) {
            body.insert(
                "system_instruction".into(),
                json!({ "parts": [{ "text": request.instructions }] }),
            );
        }

        if !request.tools.is_empty() || !request.provider_tools.is_empty() {
            let mut tools = Vec::new();

            if !request.tools.is_empty() {
                let declarations: Vec<Value> = request.tools.iter().map(|tool| declaration(tool.as_ref())).collect();
                tools.push(json!({ "function_declarations": declarations }));
            }

            tools.extend(request.provider_tools.iter().map(|tool| match tool {
                ProviderTool::WebSearch => json!({ "google_search": {} }),
            }));

            body.insert("tools".into(), tools.into());
        }

        if let Some(temperature) = request.temperature {
            body.insert(
                "generationConfig".into(),
                json!({ "temperature": php_float(temperature) }),
            );
        }

        body.into()
    }

    /// The step's answer from the lab's response body.
    ///
    /// # Errors
    ///
    /// Fails with [`AiError`] when the body is empty or holds an error.
    pub fn parse(data: &Value, model: &str) -> Result<GatewayResponse, AiError> {
        let error = &data["error"];

        if is_empty(data) || !error.is_null() {
            let code = php_string(&error["code"]).unwrap_or_else(|| "unknown".into());
            let message = php_string(&error["message"]).unwrap_or_else(|| "Unknown Gemini error.".into());

            return Err(AiError(format!("Gemini Error: [{code}] {message}")));
        }

        let candidate = &data["candidates"][0];
        let parts = candidate["content"]["parts"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let tool_calls: Vec<ToolCall> = parts
            .iter()
            .map(|part| &part["functionCall"])
            .filter(|call| !call.is_null())
            .map(|call| {
                let id = call["id"]
                    .as_str()
                    .map_or_else(|| laravel::str::uuid7().to_string(), str::to_owned);

                ToolCall {
                    result_id: Some(id.clone()),
                    id,
                    name: call["name"].as_str().unwrap_or_default().to_owned(),
                    arguments: arguments(&call["args"]),
                    reasoning_id: None,
                    reasoning_summary: None,
                }
            })
            .collect();
        let usage = &data["usageMetadata"];
        let tokens = |value: &Value| value.as_u64().unwrap_or_default();
        let cached = tokens(&usage["cachedContentTokenCount"]);
        let mut provider_content = Map::new();
        provider_content.insert("parts".into(), parts.to_vec().into());

        Ok(GatewayResponse {
            text: parts
                .iter()
                .filter(|part| !is_thought(part))
                .filter_map(|part| part["text"].as_str())
                .collect(),
            finish_reason: if tool_calls.is_empty() {
                match candidate["finishReason"].as_str() {
                    Some("STOP") => FinishReason::Stop,
                    Some("MAX_TOKENS") => FinishReason::Length,
                    Some(
                        "SAFETY"
                        | "RECITATION"
                        | "BLOCKLIST"
                        | "PROHIBITED_CONTENT"
                        | "SPII"
                        | "MALFORMED_FUNCTION_CALL",
                    ) => FinishReason::ContentFilter,
                    _ => FinishReason::Unknown,
                }
            } else {
                FinishReason::ToolCalls
            },
            tool_calls,
            provider_content,
            usage: Usage {
                prompt_tokens: tokens(&usage["promptTokenCount"]).saturating_sub(cached),
                completion_tokens: tokens(&usage["candidatesTokenCount"]),
                cache_write_input_tokens: 0,
                cache_read_input_tokens: cached,
                reasoning_tokens: tokens(&usage["thoughtsTokenCount"]),
            },
            model: model.to_owned(),
            citations: citations(candidate),
            paused: false,
        })
    }
}

#[async_trait]
impl TextGateway for Gemini {
    async fn generate(&self, request: &GatewayRequest<'_>) -> laravel::Result<GatewayResponse> {
        let http = client::base_url("https://generativelanguage.googleapis.com/v1beta")
            .header("x-goog-api-key", &request.provider.key)
            .timeout(request.timeout)
            .post(format!("models/{}:generateContent", request.model));
        let data = super::post(Lab::Gemini, http, request.provider, Self::body(request)).await?;

        Ok(Self::parse(&data, request.model)?)
    }
}

fn declaration(tool: &dyn Tool) -> Value {
    let schema = object_schema(tool);
    let mut declaration = json!({ "name": tool.name(), "description": tool.description() });

    if !schema.is_null() {
        declaration["parameters"] = nullable_types(json!({
            "type": "object",
            "properties": if schema["properties"].is_null() { json!([]) } else { schema["properties"].clone() },
            "required": if schema["required"].is_null() { json!([]) } else { schema["required"].clone() },
        }));
    }

    declaration
}

/// laravel/ai's `convertNullableTypes`: `"type": ["string", "null"]` becomes
/// `"type": "string", "nullable": true`, in every property and item.
fn nullable_types(mut schema: Value) -> Value {
    if let Some(kinds) = schema["type"].as_array()
        && kinds.iter().any(|kind| kind == "null")
    {
        let remaining: Vec<Value> = kinds.iter().filter(|kind| *kind != "null").cloned().collect();

        if let [kind] = remaining.as_slice() {
            schema["type"] = kind.clone();
            schema["nullable"] = true.into();
        }
    }

    if let Some(Value::Object(properties)) = schema.get_mut("properties") {
        for property in properties.values_mut() {
            *property = nullable_types(property.take());
        }
    }

    if let Some(items) = schema.get_mut("items").filter(|items| items.is_object()) {
        *items = nullable_types(items.take());
    }

    schema
}

fn contents(messages: &[Message]) -> Vec<Value> {
    let mut contents = Vec::new();

    for message in messages {
        match message {
            Message::User(content) => contents.push(json!({ "role": "user", "parts": [{ "text": content }] })),
            Message::Assistant {
                content,
                tool_calls,
                provider_content,
            } => {
                // An answer of this prompt goes back as the lab sent it, without its thoughts.
                if let Some(parts) = provider_content.get("parts").and_then(Value::as_array) {
                    let parts: Vec<Value> = parts
                        .iter()
                        .filter(|part| !is_thought(part))
                        .map(request_part)
                        .collect();
                    contents.push(json!({ "role": "model", "parts": parts }));
                    continue;
                }

                let mut parts = Vec::new();

                if filled(content) {
                    parts.push(json!({ "text": content }));
                }

                parts.extend(
                    tool_calls
                        .iter()
                        .map(|call| json!({ "functionCall": function_call(&call.name, &call.arguments) })),
                );

                if !parts.is_empty() {
                    contents.push(json!({ "role": "model", "parts": parts }));
                }
            }
            Message::ToolResults(results) if !results.is_empty() => contents.push(json!({
                "role": "user",
                "parts": results.iter().map(function_response).collect::<Vec<_>>(),
            })),
            Message::ToolResults(_) => {}
        }
    }

    contents
}

/// laravel/ai's `sanitizeRequestParts`: a function call goes back with only its name and
/// arguments; the part's other keys, such as `thoughtSignature`, stay.
fn request_part(part: &Value) -> Value {
    let mut part = part.clone();

    if !part["functionCall"].is_null() {
        let call = &part["functionCall"];
        part["functionCall"] = function_call(call["name"].as_str().unwrap_or_default(), &call["args"]);
    }

    part
}

fn function_call(name: &str, arguments: &Value) -> Value {
    let mut call = json!({ "name": name });

    if !is_empty(arguments) {
        call["args"] = arguments.clone();
    }

    call
}

fn function_response(result: &ToolResult) -> Value {
    json!({
        "functionResponse": {
            "name": result.name,
            "response": { "name": result.name, "content": result.result },
            "id": result.id,
        },
    })
}

fn is_thought(part: &Value) -> bool {
    match &part["thought"] {
        Value::Bool(thought) => *thought,
        Value::Null => false,
        _ => true,
    }
}

/// The legacy citation sources, then the grounding chunks the supports refer to, in the order
/// they're first referred to, each URL once.
fn citations(candidate: &Value) -> Vec<UrlCitation> {
    let mut citations: Vec<UrlCitation> = Vec::new();
    let mut push = |url: &str, title: &Value| {
        if !citations.iter().any(|citation| citation.url == url) {
            citations.push(UrlCitation::new(url, title.as_str().map(str::to_owned)));
        }
    };

    for source in candidate["citationMetadata"]["citationSources"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if let Some(uri) = source["uri"].as_str() {
            push(uri, &source["title"]);
        }
    }

    let grounding = &candidate["groundingMetadata"];
    let mut referenced: Vec<u64> = Vec::new();

    for support in grounding["groundingSupports"].as_array().into_iter().flatten() {
        for index in support["groundingChunkIndices"].as_array().into_iter().flatten() {
            if let Some(index) = index.as_u64()
                && !referenced.contains(&index)
            {
                referenced.push(index);
            }
        }
    }

    for index in referenced {
        let web = &grounding["groundingChunks"][usize::try_from(index).unwrap_or(usize::MAX)]["web"];

        if let Some(uri) = web["uri"].as_str() {
            push(uri, &web["title"]);
        }
    }

    citations
}
