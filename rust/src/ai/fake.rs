//! A gateway for tests that answers with scripted steps and records every request, standing in for
//! laravel/ai's `Agent::fake()`. Unlike PHP's fake, it answers one step at a time, so the agent's
//! real tool loop runs the scripted tool calls with the real tools.
//!
//! ```ignore
//! let gateway = Arc::new(FakeGateway::new([
//!     GatewayResponse::tool_calls([ToolCall::new("call_1", "PlaySongs", json!({ "query": "jazz" }))]),
//!     GatewayResponse::text("Playing jazz."),
//! ]));
//! app.swap_as(Arc::clone(&gateway) as Arc<dyn TextGateway>);
//! ```

use std::collections::VecDeque;
use std::sync::Mutex;

use async_trait::async_trait;
use laravel::str::Str;

use super::{GatewayRequest, GatewayResponse, Lab, Message, ProviderTool, TextGateway};

/// What the agent sent for one step.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordedRequest {
    pub lab: Lab,
    pub provider: String,
    pub key: String,
    pub model: String,
    pub instructions: String,
    pub messages: Vec<Message>,
    /// The tools' names, in order.
    pub tools: Vec<String>,
    pub provider_tools: Vec<ProviderTool>,
    pub temperature: Option<f64>,
}

#[derive(Default)]
pub struct FakeGateway {
    responses: Mutex<VecDeque<GatewayResponse>>,
    requests: Mutex<Vec<RecordedRequest>>,
}

impl FakeGateway {
    /// A gateway that answers each step with the next response. Once they run out, it answers
    /// as PHP's fake does: `Fake response for prompt: ` and the prompt's first ten words.
    pub fn new(responses: impl IntoIterator<Item = GatewayResponse>) -> Self {
        Self {
            responses: Mutex::new(responses.into_iter().collect()),
            requests: Mutex::default(),
        }
    }

    /// Every request so far, in order.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl TextGateway for FakeGateway {
    async fn generate(&self, request: &GatewayRequest<'_>) -> laravel::Result<GatewayResponse> {
        self.requests.lock().unwrap().push(RecordedRequest {
            lab: request.provider.lab,
            provider: request.provider.name.clone(),
            key: request.provider.key.clone(),
            model: request.model.to_owned(),
            instructions: request.instructions.to_owned(),
            messages: request.messages.to_vec(),
            tools: request.tools.iter().map(|tool| tool.name().to_owned()).collect(),
            provider_tools: request.provider_tools.to_vec(),
            temperature: request.temperature,
        });

        let next = self.responses.lock().unwrap().pop_front();

        Ok(next.unwrap_or_else(|| {
            let prompt = request.messages.iter().rev().find_map(|message| match message {
                Message::User(prompt) => Some(prompt.as_str()),
                _ => None,
            });

            GatewayResponse::text(format!(
                "Fake response for prompt: {}",
                prompt.unwrap_or_default().words(10)
            ))
        }))
    }
}
