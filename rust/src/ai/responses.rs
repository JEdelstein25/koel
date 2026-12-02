//! OpenAI and xAI on the Responses API, ported from laravel/ai v0.7.0's `src/Gateway/OpenAi` and
//! `src/Gateway/Xai` (BuildsTextRequests, MapsMessages, MapsTools, and ParsesTextResponses) for
//! koel's use: no attachments, structured output, or streaming. `tests/fixtures/ai/responses/`
//! holds what PHP sends.
//!
//! The first step sends the whole conversation; each step after tool calls sends only the tool
//! results with `previous_response_id`, the ID the lab gave its answer, which the answer keeps in
//! its `provider_content`. The two labs differ only in their URL, in xAI marking every tool
//! `strict`, and in provider tools: OpenAI sends WebSearch as `web_search_preview`, and xAI leaves
//! it out of the request without an error.

use async_trait::async_trait;
use laravel::http::client;
use serde_json::{Map, Value, json};

use super::php::{decode_arguments, filled, is_empty, object_schema, php_float, php_json_encode, php_string};
use super::{
    AiError, FinishReason, GatewayRequest, GatewayResponse, Lab, Message, ProviderTool, TextGateway, Tool, ToolCall,
    ToolResult, UrlCitation, Usage,
};

pub struct Responses {
    lab: Lab,
}

impl Responses {
    /// The gateway for OpenAI or xAI.
    pub fn new(lab: Lab) -> Self {
        Self { lab }
    }

    fn base_url(&self) -> &'static str {
        match self.lab {
            Lab::Xai => "https://api.x.ai/v1",
            _ => "https://api.openai.com/v1",
        }
    }

    /// The request body for one step.
    pub fn body(&self, request: &GatewayRequest<'_>) -> Value {
        let mut body = Map::new();
        body.insert("model".into(), request.model.into());
        let has_tools = !request.tools.is_empty() || !request.provider_tools.is_empty();

        match continued_response(request.messages) {
            Some((response_id, results)) => {
                body.insert("previous_response_id".into(), response_id.into());
                body.insert("input".into(), results.iter().map(map_tool_result).collect());

                if has_tools {
                    body.insert("tools".into(), self.tools(request).into());
                }
            }
            None => {
                body.insert("input".into(), input(request.instructions, request.messages).into());

                if has_tools {
                    body.insert("tool_choice".into(), "auto".into());
                    body.insert("tools".into(), self.tools(request).into());
                }
            }
        }

        if let Some(temperature) = request.temperature {
            body.insert("temperature".into(), php_float(temperature));
        }

        body.into()
    }

    fn tools(&self, request: &GatewayRequest<'_>) -> Vec<Value> {
        let tools = request.tools.iter().map(|tool| self.map_tool(tool.as_ref()));
        let provider_tools = request.provider_tools.iter().filter_map(|tool| match (self.lab, tool) {
            (Lab::OpenAi, ProviderTool::WebSearch) => Some(json!({ "type": "web_search_preview" })),
            _ => None,
        });

        tools.chain(provider_tools).collect()
    }

    fn map_tool(&self, tool: &dyn Tool) -> Value {
        let schema = object_schema(tool);

        json!({
            "type": "function",
            "name": tool.name(),
            "description": tool.description(),
            "strict": self.lab == Lab::Xai,
            "parameters": {
                "type": "object",
                "properties": if schema["properties"].is_null() { json!({}) } else { schema["properties"].clone() },
                "required": if schema["required"].is_null() { json!([]) } else { schema["required"].clone() },
                "additionalProperties": false,
            },
        })
    }

    /// The step's answer from the lab's response body.
    ///
    /// # Errors
    ///
    /// Fails with [`AiError`] when the body is empty, holds an error, or reports a failed response.
    pub fn parse(&self, data: &Value) -> Result<GatewayResponse, AiError> {
        self.validate(data)?;

        let output = data["output"].as_array().map(Vec::as_slice).unwrap_or_default();
        let last = output.last().unwrap_or(&Value::Null);
        let mut provider_content = Map::new();
        provider_content.insert("response_id".into(), data["id"].as_str().unwrap_or_default().into());

        Ok(GatewayResponse {
            text: last["content"][0]["text"].as_str().unwrap_or_default().to_owned(),
            tool_calls: tool_calls(output),
            provider_content,
            finish_reason: finish_reason(data, last),
            usage: usage(&data["usage"]),
            model: data["model"].as_str().unwrap_or_default().to_owned(),
            citations: citations(output),
            paused: false,
        })
    }

    fn validate(&self, data: &Value) -> Result<(), AiError> {
        let label = self.lab.label();
        let error = &data["error"];

        if is_empty(data) || !error.is_null() {
            let kind = php_string(&error["type"]).unwrap_or_else(|| "unknown".into());
            let message = php_string(&error["message"]).unwrap_or_else(|| format!("Unknown {label} error."));

            return Err(AiError(format!("{label} Error: [{kind}] {message}")));
        }

        if data["status"] == "failed" {
            return Err(AiError(format!(
                "{label} Error: [unknown] The response failed without an error message."
            )));
        }

        Ok(())
    }
}

#[async_trait]
impl TextGateway for Responses {
    async fn generate(&self, request: &GatewayRequest<'_>) -> laravel::Result<GatewayResponse> {
        let http = client::base_url(self.base_url())
            .token(&request.provider.key)
            .timeout(request.timeout)
            .post("responses");
        let data = super::post(self.lab, http, request.provider, self.body(request)).await?;

        Ok(self.parse(&data)?)
    }
}

/// The ID of the answer whose tool results end the conversation, when this prompt's previous step
/// asked for them.
fn continued_response(messages: &[Message]) -> Option<(&str, &[ToolResult])> {
    match messages {
        [
            ..,
            Message::Assistant { provider_content, .. },
            Message::ToolResults(results),
        ] => provider_content["response_id"]
            .as_str()
            .map(|id| (id, results.as_slice())),
        _ => None,
    }
}

fn input(instructions: &str, messages: &[Message]) -> Vec<Value> {
    let mut input = Vec::new();

    if filled(instructions) {
        input.push(json!({ "role": "system", "content": instructions }));
    }

    for message in messages {
        match message {
            Message::User(content) => input.push(json!({
                "role": "user",
                "content": [{ "type": "input_text", "text": content }],
            })),
            Message::Assistant {
                content, tool_calls, ..
            } => {
                // Each reasoning item goes before the calls it came with, then the calls without one.
                let mut reasoning_ids: Vec<&str> = Vec::new();
                for call in tool_calls {
                    if let Some(id) = call.reasoning_id.as_deref()
                        && !reasoning_ids.contains(&id)
                    {
                        reasoning_ids.push(id);
                    }
                }

                for id in reasoning_ids {
                    let calls = tool_calls
                        .iter()
                        .filter(|call| call.reasoning_id.as_deref() == Some(id));
                    let summary = calls
                        .clone()
                        .next()
                        .and_then(|call| call.reasoning_summary.clone())
                        .unwrap_or_else(|| json!([]));
                    input.push(json!({ "type": "reasoning", "id": id, "summary": summary }));
                    input.extend(calls.map(map_tool_call));
                }

                input.extend(
                    tool_calls
                        .iter()
                        .filter(|call| call.reasoning_id.is_none())
                        .map(map_tool_call),
                );

                if filled(content) {
                    input.push(json!({
                        "role": "assistant",
                        "content": [{ "type": "output_text", "text": content }],
                    }));
                }
            }
            Message::ToolResults(results) => input.extend(results.iter().map(map_tool_result)),
        }
    }

    input
}

fn map_tool_call(call: &ToolCall) -> Value {
    json!({
        "id": call.id,
        "call_id": call.result_id,
        "type": "function_call",
        "name": call.name,
        "arguments": if is_empty(&call.arguments) { "{}".to_owned() } else { php_json_encode(&call.arguments) },
    })
}

fn map_tool_result(result: &ToolResult) -> Value {
    json!({ "type": "function_call_output", "call_id": result.result_id, "output": result.result })
}

/// The function calls, each with the reasoning item before it.
fn tool_calls(output: &[Value]) -> Vec<ToolCall> {
    let mut calls = Vec::new();
    let mut reasoning: Option<&Value> = None;

    for item in output {
        match item["type"].as_str() {
            Some("reasoning") => reasoning = Some(item),
            Some("function_call") => calls.push(ToolCall {
                id: item["id"].as_str().unwrap_or_default().to_owned(),
                name: item["name"].as_str().unwrap_or_default().to_owned(),
                arguments: decode_arguments(item["arguments"].as_str()),
                result_id: item["call_id"].as_str().map(str::to_owned),
                reasoning_id: reasoning.and_then(|item| item["id"].as_str().map(str::to_owned)),
                reasoning_summary: reasoning
                    .map(|item| item["summary"].clone())
                    .filter(|summary| !summary.is_null()),
            }),
            _ => {}
        }
    }

    calls
}

fn finish_reason(data: &Value, last: &Value) -> FinishReason {
    let status = last["status"].as_str().or(data["status"].as_str()).unwrap_or_default();
    let kind = last["type"].as_str().unwrap_or_default();

    match status {
        "incomplete" => FinishReason::Length,
        "failed" => FinishReason::Error,
        "completed" => match kind {
            "message" => FinishReason::Stop,
            _ if kind.ends_with("_call") => FinishReason::ToolCalls,
            _ => FinishReason::Unknown,
        },
        _ => FinishReason::Unknown,
    }
}

fn citations(output: &[Value]) -> Vec<UrlCitation> {
    output
        .iter()
        .filter(|item| item["type"] == "message")
        .flat_map(|item| item["content"].as_array().into_iter().flatten())
        .flat_map(|content| content["annotations"].as_array().into_iter().flatten())
        .filter(|annotation| annotation["type"] == "url_citation")
        .map(|annotation| UrlCitation {
            url: annotation["url"].as_str().unwrap_or_default().to_owned(),
            title: annotation["title"].as_str().map(str::to_owned),
            start_index: annotation["start_index"].as_i64(),
            end_index: annotation["end_index"].as_i64(),
        })
        .collect()
}

fn usage(usage: &Value) -> Usage {
    let tokens = |value: &Value| value.as_u64().unwrap_or_default();
    let cached = tokens(&usage["input_tokens_details"]["cached_tokens"]);

    Usage {
        prompt_tokens: tokens(&usage["input_tokens"]).saturating_sub(cached),
        completion_tokens: tokens(&usage["output_tokens"]),
        cache_write_input_tokens: 0,
        cache_read_input_tokens: cached,
        reasoning_tokens: tokens(&usage["output_tokens_details"]["reasoning_tokens"]),
    }
}
