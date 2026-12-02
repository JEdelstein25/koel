//! The labs on the OpenAI-style chat/completions API: DeepSeek, Groq, Mistral, and OpenRouter,
//! ported from laravel/ai v0.7.0's `src/Gateway/<Lab>` (BuildsTextRequests, MapsMessages,
//! MapsTools, ParsesTextResponses, and HandlesFailoverErrors) for koel's use: no attachments,
//! structured output, or streaming. `tests/fixtures/ai/chat-completions/` holds what PHP sends.
//!
//! laravel/ai calls these with Laravel's `Http` client, not a Saloon connector, so requests are
//! built on the HTTP client directly: a bearer token and a JSON body, without an `Accept` header.

use async_trait::async_trait;
use laravel::http::client::{self, Error as HttpError};
use serde_json::{Map, Value, json};

use super::{AiError, FinishReason, GatewayRequest, GatewayResponse, Lab, Message, TextGateway, Tool, ToolCall, Usage};

pub struct ChatCompletions {
    lab: Lab,
}

impl ChatCompletions {
    /// The gateway for a chat/completions lab, or `None` for the others.
    pub fn new(lab: Lab) -> Option<Self> {
        matches!(lab, Lab::DeepSeek | Lab::Groq | Lab::Mistral | Lab::OpenRouter).then_some(Self { lab })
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
        })
    }

    fn validate(&self, data: &Value) -> Result<(), AiError> {
        let empty = match data {
            Value::Null | Value::Bool(false) => true,
            Value::Array(items) => items.is_empty(),
            Value::Object(fields) => fields.is_empty(),
            _ => false,
        };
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
        let response = client::base_url(self.base_url())
            .token(&request.provider.key)
            .timeout(request.timeout)
            .post("chat/completions")
            .json(body)
            .send()
            .await?;

        if response.failed() {
            let provider = &request.provider.name;

            return Err(match response.status().as_u16() {
                429 => AiError::rate_limited(provider).into(),
                402 => AiError::insufficient_credits(provider).into(),
                503 => AiError::overloaded(provider).into(),
                _ => HttpError::Status(Box::new(response)).into(),
            });
        }

        // PHP's `$response->json()` is null for a body that isn't JSON.
        let data = response.json::<Value>().unwrap_or(Value::Null);

        Ok(self.parse(&data)?)
    }
}

/// A tool as a chat/completions function definition.
fn map_tool(tool: &dyn Tool) -> Value {
    let schema = tool.schema();
    let schema = if is_empty(&schema) {
        Value::Null
    } else {
        disable_additional_properties(schema)
    };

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

/// laravel/ai's `ObjectSchema::disableAdditionalProperties`: every object node, nested in
/// `properties` or `items`, gets `additionalProperties: false`.
fn disable_additional_properties(mut schema: Value) -> Value {
    let is_object = match &schema["type"] {
        Value::String(kind) => kind == "object",
        Value::Array(kinds) => kinds.iter().any(|kind| kind == "object"),
        _ => false,
    };

    if let Value::Object(fields) = &mut schema {
        if is_object {
            fields.insert("additionalProperties".into(), false.into());

            if let Some(Value::Object(properties)) = fields.get_mut("properties") {
                for property in properties.values_mut() {
                    if property.is_object() {
                        *property = disable_additional_properties(property.take());
                    }
                }
            }
        }

        if let Some(items) = fields.get_mut("items").filter(|items| items.is_object()) {
            *items = disable_additional_properties(items.take());
        }
    }

    schema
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
    // json_decode($arguments ?? '{}', true) ?? [], where `{}` decodes to an empty array.
    let arguments = serde_json::from_str::<Value>(call["function"]["arguments"].as_str().unwrap_or("{}"))
        .ok()
        .filter(|arguments| !is_empty(arguments) && (arguments.is_object() || arguments.is_array()))
        .unwrap_or_else(|| Value::Array(Vec::new()));

    ToolCall {
        id: id.unwrap_or_default().to_owned(),
        name: call["function"]["name"].as_str().unwrap_or_default().to_owned(),
        arguments,
        result_id: id.map(str::to_owned),
    }
}

/// PHP's `filled()` for a string: anything but whitespace.
fn filled(value: &str) -> bool {
    !value.trim().is_empty()
}

/// What PHP treats as an empty array: `null`, `[]`, or `{}`.
fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        _ => false,
    }
}

/// A scalar as PHP's `sprintf('%s')` prints it, or `None` for null and non-scalars.
fn php_string(value: &Value) -> Option<String> {
    match value {
        Value::String(value) => Some(value.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(true) => Some("1".into()),
        Value::Bool(false) => Some(String::new()),
        _ => None,
    }
}

/// A float as PHP's `json_encode` writes it: `0` for `0.0`, `0.5` for `0.5`.
fn php_float(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        #[allow(clippy::cast_possible_truncation)]
        Value::from(value as i64)
    } else {
        serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

/// PHP's `json_encode` of a value PHP decoded with `json_decode($json, true)`: slashes and
/// non-ASCII characters escaped, empty objects and objects keyed 0..n written as lists, and
/// floats written as PHP does (`1.0`, not `1.00` or `1e0`).
fn php_json_encode(value: &Value) -> String {
    let mut out = String::new();
    write_php_json(value, &mut out);
    out
}

fn write_php_json(value: &Value, out: &mut String) {
    match value {
        Value::Null | Value::Bool(_) => out.push_str(&value.to_string()),
        Value::Number(number) => {
            let text = number.to_string();

            if text.contains(['.', 'e', 'E']) {
                let float = text.parse::<f64>().unwrap_or_default();

                if float.fract() == 0.0 && float.abs() < 1e15 {
                    out.push_str(&format!("{float:.1}"));
                } else {
                    out.push_str(&float.to_string());
                }
            } else {
                out.push_str(&text);
            }
        }
        Value::String(text) => write_php_string(text, out),
        Value::Array(items) => write_list(items.iter(), out),
        Value::Object(fields) => {
            let is_list = fields.keys().enumerate().all(|(index, key)| *key == index.to_string());

            if is_list {
                write_list(fields.values(), out);
                return;
            }

            out.push('{');
            for (index, (key, item)) in fields.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_php_string(key, out);
                out.push(':');
                write_php_json(item, out);
            }
            out.push('}');
        }
    }
}

fn write_list<'a>(items: impl Iterator<Item = &'a Value>, out: &mut String) {
    out.push('[');
    for (index, item) in items.enumerate() {
        if index > 0 {
            out.push(',');
        }
        write_php_json(item, out);
    }
    out.push(']');
}

fn write_php_string(text: &str, out: &mut String) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '/' => out.push_str("\\/"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ' '..='\u{7f}' => out.push(character),
            _ => {
                let mut units = [0; 2];
                for unit in character.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_encoded_as_php_does() {
        let decoded: Value = serde_json::from_str(
            r#"{"q":"Sigur Rós / AC\\DC 🎸","n":1.50,"m":2,"e":{},"l":{"0":"a","1":"b"},"t":"\u0001"}"#,
        )
        .unwrap();

        assert_eq!(
            php_json_encode(&decoded),
            r#"{"q":"Sigur R\u00f3s \/ AC\\DC \ud83c\udfb8","n":1.5,"m":2,"e":[],"l":["a","b"],"t":"\u0001"}"#
        );
        assert_eq!(
            php_json_encode(&serde_json::from_str("[1.0, 3e2]").unwrap()),
            "[1.0,300.0]"
        );
    }
}
