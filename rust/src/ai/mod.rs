//! What replaces laravel/ai v0.7.0's text generation, which koel's assistant (app/Ai) runs on.
//!
//! An [`Agent`] holds the instructions, the conversation so far, the [`Tool`]s the model may call,
//! and the generation options. [`Agent::prompt`] sends it to a [`Provider`] with the lab's
//! cheapest text model (`#[UseCheapestModel]`), runs the tools the model asks for, and sends the
//! results back until the model answers or the step cap is reached: `max_steps`, or
//! `round(tools * 1.5)` steps, as laravel/ai's gateways count them.
//!
//! Each lab's [`TextGateway`] turns one step into an HTTP exchange: [`chat_completions`] covers
//! DeepSeek, Groq, Mistral, and OpenRouter, [`responses`] OpenAI and xAI, [`anthropic`] Anthropic,
//! and [`gemini`] Gemini. The labs' loops stop as laravel/ai's do: the step being answered counts
//! toward the cap, except on Gemini, whose loop compares the cap with the steps before it (one
//! more request) and stops when none of the calls names one of the agent's tools. Anthropic also
//! resumes a turn the server paused (`pause_turn`) until five steps. In tests, swap a [`fake::FakeGateway`] in as
//! `Arc<dyn TextGateway>` to script the model's answers and record what it was sent.
//!
//! Errors keep laravel/ai's split: [`AiError`] for what PHP throws as `AiException` (an error in
//! the provider's answer, rate limits, missing credits, an overloaded provider), whose message
//! `AiController` returns as JSON, and other errors (failed HTTP exchanges, unsupported provider
//! tools, failing tools) for what PHP lets through as a plain 500.

pub mod agents;
pub mod anthropic;
pub mod chat_completions;
pub mod context;
pub mod conversations;
pub mod fake;
pub mod gemini;
pub mod interval;
pub mod php;
pub mod responses;
pub mod result;
pub mod serializers;
pub mod services;
pub mod tools;

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use laravel::http::client::{Error as HttpError, PendingRequest};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::config::ai::Ai;

/// The labs koel's AI settings offer (`AiSettings::PROVIDERS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Lab {
    OpenAi,
    Anthropic,
    Gemini,
    DeepSeek,
    Groq,
    Mistral,
    OpenRouter,
    Xai,
}

impl Lab {
    pub const ALL: [Self; 8] = [
        Self::OpenAi,
        Self::Anthropic,
        Self::Gemini,
        Self::DeepSeek,
        Self::Groq,
        Self::Mistral,
        Self::OpenRouter,
        Self::Xai,
    ];

    /// The `Lab` enum value PHP stores in the AI settings.
    pub fn value(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::DeepSeek => "deepseek",
            Self::Groq => "groq",
            Self::Mistral => "mistral",
            Self::OpenRouter => "openrouter",
            Self::Xai => "xai",
        }
    }

    pub fn from_value(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|lab| lab.value() == value)
    }

    /// The lab's name in laravel/ai's error messages, such as `DeepSeek Error: ...`.
    pub fn label(self) -> &'static str {
        match self {
            Self::OpenAi => "OpenAI",
            Self::Anthropic => "Anthropic",
            Self::Gemini => "Gemini",
            Self::DeepSeek => "DeepSeek",
            Self::Groq => "Groq",
            Self::Mistral => "Mistral",
            Self::OpenRouter => "OpenRouter",
            Self::Xai => "xAI",
        }
    }

    /// laravel/ai's `cheapestTextModel()` default for the lab.
    pub fn default_cheapest_text_model(self) -> &'static str {
        match self {
            Self::OpenAi => "gpt-5.4-nano",
            Self::Anthropic => "claude-haiku-4-5-20251001",
            Self::Gemini => "gemini-3.1-flash-lite-preview",
            Self::DeepSeek => "deepseek-chat",
            Self::Groq => "openai/gpt-oss-20b",
            Self::Mistral => "mistral-small-latest",
            Self::OpenRouter => "anthropic/claude-haiku-4.5",
            Self::Xai => "grok-4-1-fast-reasoning",
        }
    }
}

/// A lab with the key to call it with: what `AiProviderRegistrar` registers for an organization.
#[derive(Clone, Debug)]
pub struct Provider {
    pub lab: Lab,
    /// The name laravel/ai's messages and response meta use, `organization-<id>` in koel.
    pub name: String,
    pub key: String,
}

impl Provider {
    pub fn new(lab: Lab, name: impl Into<String>, key: impl Into<String>) -> Self {
        Self {
            lab,
            name: name.into(),
            key: key.into(),
        }
    }

    /// The configured `ai.providers.<lab>.models.text.cheapest`, or the lab's default.
    pub fn cheapest_text_model(&self) -> String {
        laravel::config()
            .section::<Ai>()
            .cheapest_text_models
            .get(&self.lab)
            .cloned()
            .unwrap_or_else(|| self.lab.default_cheapest_text_model().to_owned())
    }
}

/// A function the model may call: laravel/ai's `Tool` contract.
#[async_trait]
pub trait Tool: Send + Sync {
    /// The name the model calls it by: the PHP tool's class basename.
    fn name(&self) -> &str;

    fn description(&self) -> String;

    /// The arguments' JSON schema as PHP's `ObjectType` of the tool's `schema()` serializes it
    /// (`{"type": "object", "properties": .., "required": ..}`), or `Value::Null` for none. The
    /// gateways add `additionalProperties: false` to every object, as laravel/ai's
    /// `ObjectSchema` does.
    fn schema(&self) -> Value {
        Value::Null
    }

    /// Run the tool with the arguments the model sent, decoded as PHP's `json_decode($json, true)`
    /// does. An error stops the whole prompt, as an exception does in PHP.
    async fn handle(&self, arguments: &Value) -> laravel::Result<String>;
}

/// A tool the lab runs itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderTool {
    WebSearch,
}

impl ProviderTool {
    /// Its class basename, as laravel/ai's errors name it.
    pub fn name(self) -> &'static str {
        match self {
            Self::WebSearch => "WebSearch",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
    /// The ID the tool's result answers; the same as `id` except on the Responses API.
    pub result_id: Option<String>,
    /// The Responses API's reasoning item the call came with, which the conversation store keeps
    /// and the Responses and Anthropic gateways send back with the call.
    pub reasoning_id: Option<String>,
    pub reasoning_summary: Option<Value>,
}

impl ToolCall {
    /// A call whose result answers the same ID, as chat/completions labs return them.
    pub fn new(id: impl Into<String>, name: impl Into<String>, arguments: Value) -> Self {
        let id = id.into();

        Self {
            result_id: Some(id.clone()),
            id,
            name: name.into(),
            arguments,
            reasoning_id: None,
            reasoning_summary: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolResult {
    pub id: String,
    pub name: String,
    pub arguments: Value,
    pub result: String,
    pub result_id: Option<String>,
}

/// A message in the conversation.
#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    User(String),
    Assistant {
        content: String,
        tool_calls: Vec<ToolCall>,
        /// laravel/ai's `providerContentBlocks`: lab-specific parts of the answer to send back
        /// with it, such as DeepSeek's `reasoning_content`, Anthropic's `content` blocks,
        /// Gemini's `parts`, or the Responses API's `response_id`. The conversation store doesn't
        /// keep them, so only the answers of the current prompt have them.
        provider_content: Map<String, Value>,
    },
    ToolResults(Vec<ToolResult>),
}

impl Message {
    pub fn assistant(content: impl Into<String>) -> Self {
        Self::Assistant {
            content: content.into(),
            tool_calls: Vec::new(),
            provider_content: Map::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cache_write_input_tokens: u64,
    pub cache_read_input_tokens: u64,
    pub reasoning_tokens: u64,
}

impl std::ops::Add for Usage {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            prompt_tokens: self.prompt_tokens + other.prompt_tokens,
            completion_tokens: self.completion_tokens + other.completion_tokens,
            cache_write_input_tokens: self.cache_write_input_tokens + other.cache_write_input_tokens,
            cache_read_input_tokens: self.cache_read_input_tokens + other.cache_read_input_tokens,
            reasoning_tokens: self.reasoning_tokens + other.reasoning_tokens,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FinishReason {
    Stop,
    ToolCalls,
    Length,
    ContentFilter,
    Error,
    Unknown,
}

/// A source the lab cites after searching the web.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UrlCitation {
    pub url: String,
    pub title: Option<String>,
    pub start_index: Option<i64>,
    pub end_index: Option<i64>,
}

impl UrlCitation {
    pub fn new(url: impl Into<String>, title: Option<String>) -> Self {
        Self {
            url: url.into(),
            title,
            start_index: None,
            end_index: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Meta {
    pub provider: String,
    pub model: String,
    pub citations: Vec<UrlCitation>,
}

/// One exchange with the model and the tools it ran.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub tool_results: Vec<ToolResult>,
    pub finish_reason: FinishReason,
    pub usage: Usage,
    pub meta: Meta,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextResponse {
    /// The last step's text.
    pub text: String,
    /// Every step's usage added up.
    pub usage: Usage,
    pub meta: Meta,
    /// The messages the steps added to the conversation: each answer, then its tool results.
    pub messages: Vec<Message>,
    pub steps: Vec<Step>,
}

impl TextResponse {
    pub fn tool_calls(&self) -> impl Iterator<Item = &ToolCall> {
        self.steps.iter().flat_map(|step| &step.tool_calls)
    }

    pub fn tool_results(&self) -> impl Iterator<Item = &ToolResult> {
        self.steps.iter().flat_map(|step| &step.tool_results)
    }
}

/// What PHP throws as `Laravel\Ai\Exceptions\AiException`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiError(pub String);

impl fmt::Display for AiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AiError {}

impl AiError {
    /// `RateLimitedException::forProvider`.
    pub fn rate_limited(provider: &str) -> Self {
        Self(format!("Application rate limited by AI provider [{provider}]."))
    }

    /// `InsufficientCreditsException::forProvider`.
    pub fn insufficient_credits(provider: &str) -> Self {
        Self(format!("AI provider [{provider}] has insufficient credits or quota."))
    }

    /// `ProviderOverloadedException::forProvider`.
    pub fn overloaded(provider: &str) -> Self {
        Self(format!("AI provider [{provider}] is overloaded."))
    }
}

/// What a gateway sends for one step.
pub struct GatewayRequest<'a> {
    pub provider: &'a Provider,
    pub model: &'a str,
    pub instructions: &'a str,
    pub messages: &'a [Message],
    pub tools: &'a [Arc<dyn Tool>],
    pub provider_tools: &'a [ProviderTool],
    pub temperature: Option<f64>,
    pub timeout: Duration,
}

/// The model's answer to one step.
#[derive(Clone, Debug, PartialEq)]
pub struct GatewayResponse {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub provider_content: Map<String, Value>,
    pub finish_reason: FinishReason,
    pub usage: Usage,
    /// The model the lab says answered.
    pub model: String,
    pub citations: Vec<UrlCitation>,
    /// Anthropic's `pause_turn`: the server stopped a long turn, such as a web search, and the
    /// answer goes back as it is for the lab to resume.
    pub paused: bool,
}

impl GatewayResponse {
    /// A final answer.
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            tool_calls: Vec::new(),
            provider_content: Map::new(),
            finish_reason: FinishReason::Stop,
            usage: Usage::default(),
            model: String::new(),
            citations: Vec::new(),
            paused: false,
        }
    }

    /// An answer that asks for these tool calls.
    pub fn tool_calls(tool_calls: impl IntoIterator<Item = ToolCall>) -> Self {
        Self {
            tool_calls: tool_calls.into_iter().collect(),
            finish_reason: FinishReason::ToolCalls,
            ..Self::text("")
        }
    }
}

/// One lab's API for one step of text generation.
#[async_trait]
pub trait TextGateway: Send + Sync {
    async fn generate(&self, request: &GatewayRequest<'_>) -> laravel::Result<GatewayResponse>;
}

/// Send a gateway's POST as laravel/ai's `withErrorHandling` does, and return the answer's JSON
/// as the gateway's `validateTextResponse(array $data)` takes it.
///
/// # Errors
///
/// Fails with [`AiError`] for rate limits, missing credits, and an overloaded lab (Anthropic's 529
/// and the credit messages it sends with other failures), and with other errors for other failed
/// statuses and for answers that aren't a JSON object or list, which PHP's typed parameter
/// rejects.
async fn post(lab: Lab, request: PendingRequest, provider: &Provider, body: Value) -> laravel::Result<Value> {
    let response = request.json(body).send().await?;

    if response.failed() {
        let name = &provider.name;
        let status = response.status().as_u16();
        let overloaded = if lab == Lab::Anthropic { 529 } else { 503 };
        let message = response
            .json::<Value>()
            .ok()
            .and_then(|data| data["error"]["message"].as_str().map(str::to_lowercase))
            .unwrap_or_default();
        let out_of_credits = lab == Lab::Anthropic
            && [
                "credit balance",
                "insufficient",
                "quota exceeded",
                "exceeded your current quota",
                "billing",
            ]
            .iter()
            .any(|pattern| message.contains(pattern));

        return Err(match status {
            429 => AiError::rate_limited(name).into(),
            402 => AiError::insufficient_credits(name).into(),
            _ if status == overloaded => AiError::overloaded(name).into(),
            _ if out_of_credits => AiError::insufficient_credits(name).into(),
            _ => HttpError::Status(Box::new(response)).into(),
        });
    }

    match response.json::<Value>() {
        Ok(data @ (Value::Object(_) | Value::Array(_))) => Ok(data),
        _ => Err(laravel::Error::msg(format!(
            "The {} answer isn't a JSON object or list.",
            lab.label()
        ))),
    }
}

/// laravel/ai's default prompt timeout.
pub const TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone, Default)]
pub struct Agent {
    pub instructions: String,
    /// The conversation before the prompt.
    pub messages: Vec<Message>,
    pub tools: Vec<Arc<dyn Tool>>,
    pub provider_tools: Vec<ProviderTool>,
    /// `#[Temperature]`; koel's assistant uses `0`.
    pub temperature: Option<f64>,
    /// `#[MaxSteps]`; without it, `round(tools * 1.5)` counting provider tools.
    pub max_steps: Option<usize>,
}

impl Agent {
    pub fn new(instructions: impl Into<String>) -> Self {
        Self {
            instructions: instructions.into(),
            ..Self::default()
        }
    }

    fn step_cap(&self) -> usize {
        // PHP's round() of n * 1.5 rounds halves away from zero.
        self.max_steps
            .unwrap_or_else(|| (3 * (self.tools.len() + self.provider_tools.len())).div_ceil(2))
    }

    /// Send `prompt` after the conversation so far to the provider's cheapest text model, run the
    /// tools it calls, and return its answer.
    ///
    /// # Errors
    ///
    /// Fails with [`AiError`] when the lab answers with an error, and with other errors when the
    /// lab can't be reached or rejects the request, the lab doesn't support a provider tool, or a
    /// tool fails.
    pub async fn prompt(&self, provider: &Provider, prompt: &str) -> laravel::Result<TextResponse> {
        let gateway = gateway_for(provider.lab).await?;
        let model = provider.cheapest_text_model();
        let cap = self.step_cap();
        let gemini = provider.lab == Lab::Gemini;
        let mut conversation = self.messages.clone();
        conversation.push(Message::User(prompt.to_owned()));
        let start = conversation.len();
        let mut steps: Vec<Step> = Vec::new();

        loop {
            let response = gateway
                .generate(&GatewayRequest {
                    provider,
                    model: &model,
                    instructions: &self.instructions,
                    messages: &conversation,
                    tools: &self.tools,
                    provider_tools: &self.provider_tools,
                    temperature: self.temperature,
                    timeout: TIMEOUT,
                })
                .await?;

            conversation.push(Message::Assistant {
                content: response.text.clone(),
                tool_calls: response.tool_calls.clone(),
                provider_content: response.provider_content,
            });

            let mut step = Step {
                text: response.text,
                tool_calls: response.tool_calls,
                tool_results: Vec::new(),
                finish_reason: response.finish_reason,
                usage: response.usage,
                meta: Meta {
                    provider: provider.name.clone(),
                    model: response.model,
                    citations: response.citations,
                },
            };

            // The step being answered counts, so a cap of 3 sends at most 3 requests; Gemini's
            // loop counts only the steps before it.
            let answered = if gemini { steps.len() } else { steps.len() + 1 };
            let more = step.finish_reason == FinishReason::ToolCalls && !step.tool_calls.is_empty() && answered < cap;

            if response.paused && steps.len() + 1 < self.max_steps.unwrap_or(5) {
                steps.push(step);
                continue;
            }

            if more {
                step.tool_results = self.run_tools(&step.tool_calls).await?;
            }

            if !more || (gemini && step.tool_results.is_empty()) {
                let text = step.text.clone();
                let meta = step.meta.clone();
                steps.push(step);

                return Ok(TextResponse {
                    text,
                    usage: steps.iter().fold(Usage::default(), |sum, step| sum + step.usage),
                    meta,
                    messages: conversation.split_off(start),
                    steps,
                });
            }

            conversation.push(Message::ToolResults(step.tool_results.clone()));
            steps.push(step);
        }
    }

    /// Run each call whose tool exists, in order. Calls to unknown tools get no result.
    async fn run_tools(&self, calls: &[ToolCall]) -> laravel::Result<Vec<ToolResult>> {
        let mut results = Vec::new();

        for call in calls {
            let Some(tool) = self.tools.iter().find(|tool| tool.name() == call.name) else {
                continue;
            };

            results.push(ToolResult {
                id: call.id.clone(),
                name: call.name.clone(),
                arguments: call.arguments.clone(),
                result: tool.handle(&call.arguments).await?,
                result_id: call.result_id.clone(),
            });
        }

        Ok(results)
    }
}

/// The swapped-in `Arc<dyn TextGateway>` when a test registered one, else the lab's gateway.
pub(crate) async fn gateway_for(lab: Lab) -> laravel::Result<Arc<dyn TextGateway>> {
    if let Ok(gateway) = laravel::resolve::<dyn TextGateway>().await {
        return Ok(gateway.into());
    }

    Ok(match lab {
        Lab::OpenAi | Lab::Xai => Arc::new(responses::Responses::new(lab)),
        Lab::Anthropic => Arc::new(anthropic::Anthropic),
        Lab::Gemini => Arc::new(gemini::Gemini),
        Lab::DeepSeek | Lab::Groq | Lab::Mistral | Lab::OpenRouter => {
            Arc::new(chat_completions::ChatCompletions::new(lab))
        }
    })
}
