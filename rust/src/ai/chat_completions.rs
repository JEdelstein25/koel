//! The labs on the OpenAI-style chat/completions API: DeepSeek, Groq, Mistral, and OpenRouter,
//! ported from laravel/ai v0.7.0's `src/Gateway/<Lab>` (BuildsTextRequests, MapsMessages,
//! MapsTools, ParsesTextResponses, and HandlesFailoverErrors) for koel's use: no attachments,
//! structured output, or streaming. `tests/fixtures/ai/chat-completions/` holds what PHP sends.
//!
//! laravel/ai calls these with Laravel's `Http` client, not a Saloon connector, so requests are
//! built on the HTTP client directly: a bearer token and a JSON body, without an `Accept` header.

use async_trait::async_trait;
use laravel::http::client;
use serde_json::{Map, Value, json};

use super::php::{decode_arguments, filled, is_empty, object_schema, php_float, php_json_encode, php_string};
use super::{AiError, FinishReason, GatewayRequest, GatewayResponse, Lab, Message, TextGateway, Tool, ToolCall, Usage};

pub struct ChatCompletions {
    lab: Lab,
}

impl ChatCompletions {
    /// The gateway for DeepSeek, Groq, Mistral, or OpenRouter.
    pub fn new(lab: Lab) -> Self {
        Self { lab }
    }

    fn base_url(&self) -> &'static str {
        match self.lab {
            Lab::DeepSeek => "https://api.deepseek.com/v1",
            Lab::Groq => "https://api.groq.com/openai/v1",
            Lab::Mistral => "https://api.mistral.ai/v1",
            _ => "https://openrouter.ai/api/v1",
        }
    }

    /// The request body for one step.
    ///
    /// # Errors
    ///
    /// Fails when the request has provider tools, which these labs don't support.
    pub fn body(&self, request: &GatewayRequest<'_>) -> laravel::Result<Value> {
        if let Some(tool) = request.provider_tools.first() {
            return Err(laravel::Error::msg(format!(
                "{} does not support [{}] provider tools.",
                self.lab.label(),
                tool.name()
            )));
        }

        let mut body = Map::new();
        body.insert("model".into(), request.model.into());
        body.insert(
            "messages".into(),
            self.messages(request.instructions, request.messages).into(),
        );

        if !request.tools.is_empty() {
            body.insert("tool_choice".into(), "auto".into());
            body.insert(
                "tools".into(),
                request.tools.iter().map(|tool| map_tool(tool.as_ref())).collect(),
            );
        }

        if let Some(temperature) = request.temperature {
            body.insert("temperature".into(), php_float(temperature));
        }

        Ok(body.into())
    }

    fn messages(&self, instructions: &str, messages: &[Message]) -> Vec<Value> {
        let mut mapped = Vec::new();

        if filled(instructions) {
            mapped.push(json!({ "role": "system", "content": instructions }));
        }

        for message in messages {
            match message {
                Message::User(content) => mapped.push(json!({ "role": "user", "content": content })),
                Message::Assistant {
                    content,
                    tool_calls,
                    provider_content,
                } => {
                    let mut assistant = Map::new();
                    assistant.insert("role".into(), "assistant".into());

                    if filled(content) {
                        assistant.insert("content".into(), content.as_str().into());
                    }

                    if !tool_calls.is_empty() {
                        assistant.insert("tool_calls".into(), tool_calls.iter().map(map_tool_call).collect());

                        // DeepSeek's thinking mode wants its reasoning back with each tool call.
                        if self.lab == Lab::DeepSeek {
                            let reasoning = provider_content.get("reasoning_content").cloned();
                            assistant.insert("reasoning_content".into(), reasoning.unwrap_or_else(|| "".into()));
                        }
                    }

                    mapped.push(assistant.into());
                }
                Message::ToolResults(results) => mapped.extend(results.iter().map(|result| {
                    json!({
                        "role": "tool",
                        "tool_call_id": result.result_id.as_ref().unwrap_or(&result.id),
                        "content": result.result,
                    })
                })),
            }
        }

        mapped
    }

    /// The step's answer from the lab's response body.
    ///
    /// # Errors
    ///
    /// Fails with [`AiError`] when the body is empty or holds an error.
    pub fn parse(&self, data: &Value) -> Result<GatewayResponse, AiError> {
        self.validate(data)?;

        let choice = &data["choices"][0];
        let message = &choice["message"];
        let tool_calls = message["tool_calls"]
            .as_array()
            .map(|calls| calls.iter().map(parse_tool_call).collect())
            .unwrap_or_default();
        let mut provider_content = Map::new();

        if self.lab == Lab::DeepSeek
            && let Some(reasoning) = message["reasoning_content"]
                .as_str()
                .filter(|reasoning| filled(reasoning))
        {
            provider_content.insert("reasoning_content".into(), reasoning.into());
        }

        Ok(GatewayResponse {
            text: message["content"].as_str().unwrap_or_default().to_owned(),
            tool_calls,
            provider_content,
            finish_reason: match choice["finish_reason"].as_str() {
                Some("stop") => FinishReason::Stop,
                Some("tool_calls") => FinishReason::ToolCalls,
                Some("length") => FinishReason::Length,
                Some("content_filter") => FinishReason::ContentFilter,
                _ => FinishReason::Unknown,
            },
            usage: self.usage(&data["usage"]),
            model: data["model"].as_str().unwrap_or_default().to_owned(),
            citations: Vec::new(),
            paused: false,
        })
    }

    fn validate(&self, data: &Value) -> Result<(), AiError> {
        let empty = is_empty(data);
        let error = &data["error"];
        let mistral_error = self.lab == Lab::Mistral && data["object"] == "error";

        if !empty && error.is_null() && !mistral_error {
            return Ok(());
        }

        let kind = php_string(&error["type"])
            .or_else(|| {
                (self.lab == Lab::OpenRouter)
                    .then(|| php_string(&error["code"]))
                    .flatten()
            })
            .unwrap_or_else(|| "unknown".into());
        let message = php_string(&error["message"]).unwrap_or_else(|| format!("Unknown {} error.", self.lab.label()));

        Err(AiError(format!("{} Error: [{kind}] {message}", self.lab.label())))
    }

    fn usage(&self, usage: &Value) -> Usage {
        let tokens = |value: &Value| value.as_u64().unwrap_or_default();
        let mut mapped = Usage {
            prompt_tokens: tokens(&usage["prompt_tokens"]),
            completion_tokens: tokens(&usage["completion_tokens"]),
            ..Usage::default()
        };

        match self.lab {
            Lab::DeepSeek => {
                mapped.cache_read_input_tokens = tokens(&usage["prompt_cache_hit_tokens"]);
                mapped.reasoning_tokens = tokens(&usage["completion_tokens_details"]["reasoning_tokens"]);
            }
            Lab::Groq | Lab::OpenRouter => {
                mapped.cache_read_input_tokens = tokens(&usage["prompt_tokens_details"]["cached_tokens"]);
                mapped.reasoning_tokens = tokens(&usage["completion_tokens_details"]["reasoning_tokens"]);

                if self.lab == Lab::OpenRouter {
                    mapped.cache_write_input_tokens = tokens(&usage["prompt_tokens_details"]["cache_write_tokens"]);
                }
            }
            _ => {}
        }

        mapped
    }
}

#[async_trait]
impl TextGateway for ChatCompletions {
    async fn generate(&self, request: &GatewayRequest<'_>) -> laravel::Result<GatewayResponse> {
        let body = self.body(request)?;
        let http = client::base_url(self.base_url())
            .token(&request.provider.key)
            .timeout(request.timeout)
            .post("chat/completions");
        let data = super::post(self.lab, http, request.provider, body).await?;

        Ok(self.parse(&data)?)
    }
}

/// A tool as a chat/completions function definition.
fn map_tool(tool: &dyn Tool) -> Value {
    let schema = object_schema(tool);

    json!({
        "type": "function",
        "function": {
            "name": tool.name(),
            "description": tool.description(),
            "parameters": {
                "type": "object",
                "properties": if schema["properties"].is_null() { json!({}) } else { schema["properties"].clone() },
                "required": if schema["required"].is_null() { json!([]) } else { schema["required"].clone() },
                "additionalProperties": false,
            },
        },
    })
}

fn map_tool_call(call: &ToolCall) -> Value {
    json!({
        "id": call.result_id.as_ref().unwrap_or(&call.id),
        "type": "function",
        "function": {
            "name": call.name,
            // json_encode($arguments ?: (object) []): no arguments send `{}`.
            "arguments": if is_empty(&call.arguments) { "{}".to_owned() } else { php_json_encode(&call.arguments) },
        },
    })
}

fn parse_tool_call(call: &Value) -> ToolCall {
    let id = call["id"].as_str();
    let arguments = decode_arguments(call["function"]["arguments"].as_str());

    ToolCall {
        id: id.unwrap_or_default().to_owned(),
        name: call["function"]["name"].as_str().unwrap_or_default().to_owned(),
        arguments,
        result_id: id.map(str::to_owned),
        reasoning_id: None,
        reasoning_summary: None,
    }
}
