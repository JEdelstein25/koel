//! Anthropic's Messages API, ported from laravel/ai v0.7.0's `src/Gateway/Anthropic`
//! (BuildsTextRequests, CreatesAnthropicClient, MapsMessages, MapsTools, and ParsesTextResponses)
//! for koel's use: no attachments, structured output, web fetch, or streaming.
//! `tests/fixtures/ai/anthropic/` holds what PHP sends.
//!
//! Each answer keeps its content blocks in `provider_content["content"]`, and the next step of the
//! same prompt sends them back as they came, server tool blocks such as a web search included,
//! where PHP appends the previous answer's content to the request body.

use async_trait::async_trait;
use laravel::http::client;
use serde_json::{Map, Value, json};

use super::php::{arguments, filled, is_empty, object_schema, php_float, php_string};
use super::{
    AiError, FinishReason, GatewayRequest, GatewayResponse, Lab, Message, ProviderTool, TextGateway, Tool, ToolCall,
    UrlCitation, Usage,
};

pub struct Anthropic;

impl Anthropic {
    /// The request body for one step.
    pub fn body(request: &GatewayRequest<'_>) -> Value {
        let mut body = Map::new();
        body.insert("model".into(), request.model.into());
        body.insert("messages".into(), messages(request.messages).into());
        body.insert("max_tokens".into(), 64_000.into());

        if filled(request.instructions) {
            body.insert("system".into(), request.instructions.into());
        }

        let tools: Vec<Value> = request
            .tools
            .iter()
            .map(|tool| map_tool(tool.as_ref()))
            .chain(request.provider_tools.iter().map(|tool| match tool {
                ProviderTool::WebSearch => json!({ "type": "web_search_20250305", "name": "web_search" }),
            }))
            .collect();

        if !tools.is_empty() {
            body.insert("tools".into(), tools.into());
            body.insert("tool_choice".into(), json!({ "type": "auto" }));
        }

        if let Some(temperature) = request.temperature {
            body.insert("temperature".into(), php_float(temperature));
        }

        body.into()
    }

    /// The step's answer from the lab's response body.
    ///
    /// # Errors
    ///
    /// Fails with [`AiError`] when the body is empty or is an error.
    pub fn parse(data: &Value) -> Result<GatewayResponse, AiError> {
        if is_empty(data) || data["type"] == "error" {
            let error = &data["error"];
            let kind = php_string(&error["type"]).unwrap_or_else(|| "unknown".into());
            let message = php_string(&error["message"]).unwrap_or_else(|| "Unknown Anthropic error.".into());

            return Err(AiError(format!("Anthropic Error: [{kind}] {message}")));
        }

        let content = data["content"].as_array().map(Vec::as_slice).unwrap_or_default();
        let blocks = |kind: &'static str| content.iter().filter(move |block| block["type"] == kind);
        let usage = &data["usage"];
        let tokens = |value: &Value| value.as_u64().unwrap_or_default();
        let mut provider_content = Map::new();
        provider_content.insert("content".into(), content.to_vec().into());

        Ok(GatewayResponse {
            text: blocks("text").filter_map(|block| block["text"].as_str()).collect(),
            tool_calls: blocks("tool_use")
                .map(|block| {
                    let id = block["id"].as_str();

                    ToolCall {
                        id: id.unwrap_or_default().to_owned(),
                        name: block["name"].as_str().unwrap_or_default().to_owned(),
                        arguments: arguments(&block["input"]),
                        result_id: id.map(str::to_owned),
                        reasoning_id: None,
                        reasoning_summary: None,
                    }
                })
                .collect(),
            provider_content,
            finish_reason: match data["stop_reason"].as_str() {
                Some("end_turn" | "stop_sequence") => FinishReason::Stop,
                Some("tool_use") => FinishReason::ToolCalls,
                Some("max_tokens") => FinishReason::Length,
                _ => FinishReason::Unknown,
            },
            usage: Usage {
                prompt_tokens: tokens(&usage["input_tokens"]),
                completion_tokens: tokens(&usage["output_tokens"]),
                cache_write_input_tokens: tokens(&usage["cache_creation_input_tokens"]),
                cache_read_input_tokens: tokens(&usage["cache_read_input_tokens"]),
                reasoning_tokens: 0,
            },
            model: data["model"].as_str().unwrap_or_default().to_owned(),
            citations: citations(content),
            paused: data["stop_reason"] == "pause_turn",
        })
    }
}

#[async_trait]
impl TextGateway for Anthropic {
    async fn generate(&self, request: &GatewayRequest<'_>) -> laravel::Result<GatewayResponse> {
        let http = client::base_url("https://api.anthropic.com/v1")
            .header("x-api-key", &request.provider.key)
            .header("anthropic-version", "2023-06-01")
            .header("anthropic-beta", "web-fetch-2025-09-10")
            .timeout(request.timeout)
            .post("messages");
        let data = super::post(Lab::Anthropic, http, request.provider, Self::body(request)).await?;

        Ok(Self::parse(&data)?)
    }
}

fn map_tool(tool: &dyn Tool) -> Value {
    let schema = object_schema(tool);
    let mut input_schema = json!({ "type": "object", "properties": {} });

    if !schema.is_null() {
        if schema["properties"].is_object() {
            input_schema["properties"] = schema["properties"].clone();
        }
        input_schema["required"] = if schema["required"].is_null() {
            json!([])
        } else {
            schema["required"].clone()
        };
    }

    json!({ "name": tool.name(), "description": tool.description(), "input_schema": input_schema })
}

fn messages(messages: &[Message]) -> Vec<Value> {
    let mut mapped = Vec::new();

    for message in messages {
        match message {
            Message::User(content) => mapped.push(json!({
                "role": "user",
                "content": [{ "type": "text", "text": content }],
            })),
            Message::Assistant {
                content,
                tool_calls,
                provider_content,
            } => {
                if let Some(blocks) = provider_content
                    .get("content")
                    .and_then(Value::as_array)
                    .filter(|blocks| !blocks.is_empty())
                {
                    mapped.push(json!({ "role": "assistant", "content": tool_inputs_as_objects(blocks) }));
                    continue;
                }

                let mut parts = Vec::new();

                // Reasoning a Responses lab gave with the calls, as thinking blocks.
                let mut reasoning_ids: Vec<&str> = Vec::new();
                for call in tool_calls {
                    if let Some(id) = call.reasoning_id.as_deref()
                        && !reasoning_ids.contains(&id)
                    {
                        reasoning_ids.push(id);
                        parts.push(json!({ "type": "thinking", "thinking": thinking(&call.reasoning_summary) }));
                    }
                }

                if filled(content) {
                    parts.push(json!({ "type": "text", "text": content }));
                }

                parts.extend(tool_calls.iter().map(|call| {
                    json!({
                        "type": "tool_use",
                        "id": call.id,
                        "name": call.name,
                        "input": if is_empty(&call.arguments) { json!({}) } else { call.arguments.clone() },
                    })
                }));

                if !parts.is_empty() {
                    mapped.push(json!({ "role": "assistant", "content": parts }));
                }
            }
            Message::ToolResults(results) => mapped.push(json!({
                "role": "user",
                "content": results
                    .iter()
                    .map(|result| json!({ "type": "tool_result", "tool_use_id": result.id, "content": result.result }))
                    .collect::<Vec<_>>(),
            })),
        }
    }

    mapped
}

/// A reasoning summary as thinking text: its parts' `text` joined by newlines, or the string.
fn thinking(summary: &Option<Value>) -> String {
    match summary {
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        Some(Value::String(text)) => text.clone(),
        _ => String::new(),
    }
}

/// laravel/ai's `ensureToolInputIsObject`: `(object) $input` for tool use blocks, so an empty
/// input goes as `{}` and a list as an object keyed by index.
fn tool_inputs_as_objects(blocks: &[Value]) -> Vec<Value> {
    blocks
        .iter()
        .map(|block| {
            let mut block = block.clone();

            if matches!(block["type"].as_str(), Some("tool_use" | "server_tool_use")) {
                block["input"] = match block["input"].take() {
                    Value::Object(input) => Value::Object(input),
                    Value::Array(items) => items
                        .into_iter()
                        .enumerate()
                        .map(|(index, item)| (index.to_string(), item))
                        .collect::<Map<_, _>>()
                        .into(),
                    Value::Null => json!({}),
                    scalar => json!({ "scalar": scalar }),
                };
            }

            block
        })
        .collect()
}

/// The sources of web search results and of the text's citations, each URL once. Like
/// laravel/ai, it reads search results from `search_results`, which the API doesn't send (it
/// sends `content`), so only the text's citations count.
fn citations(content: &[Value]) -> Vec<UrlCitation> {
    let mut citations: Vec<UrlCitation> = Vec::new();
    let mut push = |source: &Value| {
        let url = source["url"].as_str().unwrap_or_default();

        if !citations.iter().any(|citation| citation.url == url) {
            citations.push(UrlCitation::new(url, source["title"].as_str().map(str::to_owned)));
        }
    };

    for block in content {
        match block["type"].as_str() {
            Some("web_search_tool_result") => block["search_results"]
                .as_array()
                .into_iter()
                .flatten()
                .for_each(&mut push),
            Some("text") => block["citations"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|citation| citation["type"] == "web_search_result_location")
                .for_each(&mut push),
            _ => {}
        }
    }

    citations
}
