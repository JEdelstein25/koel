//! laravel/ai's conversation memory (`RemembersConversations`, the `RememberConversation`
//! middleware and `DatabaseConversationStore`), which koel's assistant uses to continue a chat.
//!
//! A [`Conversation`] reads and writes the same `agent_conversations` and
//! `agent_conversation_messages` rows PHP does, so either app continues a conversation the other
//! started. One change from PHP: a conversation loads only for the user it belongs to. PHP's
//! `continue($id, as: $user)` loads any conversation ID it is given; here another user's or an
//! unknown ID starts a new conversation (decision on #8).

use std::sync::{Arc, Mutex};

use laravel::model::{create, update};
use laravel::str::Uuid;
use serde_json::{Map, Value, json};

use super::{Agent, GatewayRequest, Message, Provider, TIMEOUT, TextResponse, Tool, ToolCall, ToolResult};
use crate::config::ai::Ai;
use crate::helpers::json_encode;
use crate::models::{AgentConversation, AgentConversationMessage, JsonText, UuidKey, now};

/// How many of the latest messages a continued conversation sends (`maxConversationMessages()`).
pub const MAX_MESSAGES: u64 = 100;

const TITLE_INSTRUCTIONS: &str = "Generate a concise 3-5 word title for a conversation that starts with the following message. Respond with only the title, no quotes or punctuation.";

/// A user's conversation with an agent: a new one until the first prompt stores it.
#[derive(Clone, Debug)]
pub struct Conversation {
    /// The PHP agent class the messages name, such as `App\Ai\Agents\KoelAssistant`.
    agent: String,
    user_id: i64,
    id: Option<String>,
}

impl Conversation {
    /// A new conversation (`forUser($user)`).
    pub fn start(agent: impl Into<String>, user_id: i64) -> Self {
        Self {
            agent: agent.into(),
            user_id,
            id: None,
        }
    }

    /// The conversation `id` when it belongs to the user, else a new one (`continue($id, as:
    /// $user)`, scoped to the user).
    pub async fn resume(agent: impl Into<String>, user_id: i64, id: &str) -> laravel::Result<Self> {
        let owned = AgentConversation::query()
            .filter(AgentConversation::id.eq(UuidKey::new(id)))
            .filter(AgentConversation::user_id.eq(user_id))
            .first()
            .await?
            .is_some();

        Ok(Self {
            agent: agent.into(),
            user_id,
            id: owned.then(|| id.to_owned()),
        })
    }

    /// The stored conversation's ID, once there is one.
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    /// The latest [`MAX_MESSAGES`] stored messages, oldest first, with each assistant row's tool
    /// calls and results rebuilt as messages (`getLatestConversationMessages`).
    pub async fn messages(&self) -> laravel::Result<Vec<Message>> {
        let Some(id) = &self.id else {
            return Ok(Vec::new());
        };

        let mut rows = AgentConversationMessage::query()
            .filter(AgentConversationMessage::conversation_id.eq(UuidKey::new(id)))
            .order_by(AgentConversationMessage::id.desc())
            .limit(MAX_MESSAGES)
            .get()
            .await?;
        rows.reverse();

        Ok(rows.into_iter().flat_map(rebuild).collect())
    }

    /// Prompts `agent` after the conversation so far, then stores the prompt and the answer,
    /// first storing the conversation under a generated title when it is new.
    ///
    /// # Errors
    ///
    /// Fails as [`Agent::prompt`] does, storing nothing, or when the rows can't be written.
    pub async fn prompt(&mut self, agent: &Agent, provider: &Provider, prompt: &str) -> laravel::Result<TextResponse> {
        let agent = Agent {
            messages: self.messages().await?,
            ..agent.clone()
        };
        let response = agent.prompt(provider, prompt).await?;

        let id = match &self.id {
            Some(id) => id.clone(),
            None => {
                let title = title(provider, prompt).await;
                let id = next_uuid7();
                create!(AgentConversation {
                    id: UuidKey::new(&id),
                    user_id: Some(self.user_id),
                    title,
                })
                .await?;
                self.id = Some(id.clone());
                id
            }
        };

        self.store(&id, "user", prompt, [json!([]), json!([]), json!([]), json!([])])
            .await?;
        self.store(
            &id,
            "assistant",
            &response.text,
            [
                as_php_array(Value::Array(response.tool_calls().map(stored_tool_call).collect())),
                as_php_array(Value::Array(response.tool_results().map(stored_tool_result).collect())),
                serde_json::to_value(response.usage)?,
                serde_json::to_value(&response.meta)?,
            ],
        )
        .await?;

        Ok(response)
    }

    /// Inserts one message and touches the conversation with the same time
    /// (`storeUserMessage`, `storeAssistantMessage`).
    async fn store(
        &self,
        conversation_id: &str,
        role: &str,
        content: &str,
        [tool_calls, tool_results, usage, meta]: [Value; 4],
    ) -> laravel::Result<()> {
        let now = now();

        create!(AgentConversationMessage {
            id: UuidKey::new(next_uuid7()),
            conversation_id: UuidKey::new(conversation_id),
            user_id: Some(self.user_id),
            agent: &self.agent,
            role,
            content,
            // koel's prompts have no attachments.
            attachments: JsonText(json!([])),
            tool_calls: JsonText(tool_calls),
            tool_results: JsonText(tool_results),
            usage: JsonText(usage),
            meta: JsonText(meta),
            created: Some(now),
            updated: Some(now),
        })
        .await?;

        update!(AgentConversation::query().filter(AgentConversation::id.eq(UuidKey::new(conversation_id))) {
            updated: Some(now),
        })
        .await?;

        Ok(())
    }
}

/// The messages one stored row stands for.
fn rebuild(row: AgentConversationMessage) -> Vec<Message> {
    if row.role == "user" {
        return vec![Message::User(row.content)];
    }

    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let text = |value: &Value| value.as_str().map(str::to_owned);
    let tool_calls: Vec<ToolCall> = list(&row.tool_calls)
        .iter()
        .map(|call| ToolCall {
            id: text(&call["id"]).unwrap_or_default(),
            name: text(&call["name"]).unwrap_or_default(),
            arguments: call.get("arguments").cloned().unwrap_or(Value::Array(Vec::new())),
            result_id: text(&call["result_id"]),
            reasoning_id: text(&call["reasoning_id"]),
            reasoning_summary: call
                .get("reasoning_summary")
                .filter(|summary| !summary.is_null())
                .cloned(),
        })
        .collect();

    if tool_calls.is_empty() {
        return vec![Message::assistant(row.content)];
    }

    let tool_results: Vec<ToolResult> = list(&row.tool_results)
        .iter()
        .map(|result| ToolResult {
            id: text(&result["id"]).unwrap_or_default(),
            name: text(&result["name"]).unwrap_or_default(),
            arguments: result.get("arguments").cloned().unwrap_or(Value::Array(Vec::new())),
            result: match &result["result"] {
                Value::String(text) => text.clone(),
                other => json_encode(other),
            },
            result_id: text(&result["result_id"]),
        })
        .collect();

    let mut messages = vec![Message::Assistant {
        content: row.content,
        tool_calls,
        provider_content: Map::new(),
    }];
    if !tool_results.is_empty() {
        messages.push(Message::ToolResults(tool_results));
    }

    messages
}

/// `ToolCall::toArray()`.
fn stored_tool_call(call: &ToolCall) -> Value {
    json!({
        "id": call.id,
        "name": call.name,
        "arguments": call.arguments,
        "result_id": call.result_id,
        "reasoning_id": call.reasoning_id,
        "reasoning_summary": call.reasoning_summary,
    })
}

/// `ToolResult::toArray()`.
fn stored_tool_result(result: &ToolResult) -> Value {
    json!({
        "id": result.id,
        "name": result.name,
        "arguments": result.arguments,
        "result": result.result,
        "result_id": result.result_id,
    })
}

/// The value as PHP holds it after `json_decode($json, true)`, where an empty object is an
/// empty array and `json_encode` writes it as `[]`.
fn as_php_array(value: Value) -> Value {
    match value {
        Value::Object(map) if map.is_empty() => Value::Array(Vec::new()),
        Value::Object(map) => Value::Object(map.into_iter().map(|(key, value)| (key, as_php_array(value))).collect()),
        Value::Array(items) => Value::Array(items.into_iter().map(as_php_array).collect()),
        other => other,
    }
}

/// A version 7 UUID later than every earlier one from this process, as ramsey/uuid's
/// `Str::uuid7()` generates them, so the messages of one prompt sort in the order they were
/// stored even within a millisecond.
fn next_uuid7() -> String {
    static LAST: Mutex<u128> = Mutex::new(0);

    let mut last = LAST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut next = laravel::str::uuid7().as_u128();
    if next <= *last {
        // The same millisecond: count up in the random bits, below the variant bits.
        next = *last + 1;
    }
    *last = next;

    Uuid::from_u128(next).to_string()
}

/// The new conversation's title (`RememberConversation::generateTitle`): what the provider's
/// cheapest model calls it, or the prompt cut short when generating titles is off or fails.
async fn title(provider: &Provider, prompt: &str) -> String {
    if !laravel::config().section::<Ai>().generate_title {
        return str_limit(prompt, 50, true);
    }

    match generated_title(provider, prompt).await {
        Ok(title) => str_limit(&title, 100, false),
        Err(_) => str_limit(prompt, 100, true),
    }
}

async fn generated_title(provider: &Provider, prompt: &str) -> laravel::Result<String> {
    let gateway = super::gateway_for(provider.lab).await?;
    let model = provider.cheapest_text_model();
    let tools: [Arc<dyn Tool>; 0] = [];

    let response = gateway
        .generate(&GatewayRequest {
            provider,
            model: &model,
            instructions: TITLE_INSTRUCTIONS,
            messages: &[Message::User(str_limit(prompt, 500, false))],
            tools: &tools,
            provider_tools: &[],
            temperature: None,
            timeout: TIMEOUT,
        })
        .await?;

    Ok(response.text)
}

/// Laravel's `Str::limit($value, $limit, '...', $preserveWords)`, which measures and cuts by
/// `mb_strwidth`, where wide East Asian characters count two.
fn str_limit(value: &str, limit: usize, preserve_words: bool) -> String {
    const END: &str = "...";
    // PHP's rtrim() and trim() default characters.
    let php_space: &[char] = &[' ', '\t', '\n', '\r', '\0', '\x0B'];

    if width(value) <= limit {
        return value.to_owned();
    }

    if !preserve_words {
        return format!("{}{END}", strimwidth(value, limit).trim_end_matches(php_space));
    }

    let value = strip_tags(value)
        .split(['\n', '\r'])
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let value = value.trim_matches(php_space);
    let trimmed = strimwidth(value, limit).trim_end_matches(php_space);

    // mb_substr($value, $limit, 1) counts characters, not width.
    if value.chars().nth(limit) == Some(' ') {
        return format!("{trimmed}{END}");
    }

    // preg_replace('/(.*)\s.*/', '$1', ...): drop the last ASCII whitespace and what follows it.
    let cut = trimmed
        .rfind([' ', '\t', '\n', '\x0B', '\x0C', '\r'])
        .map_or(trimmed, |index| &trimmed[..index]);

    format!("{cut}{END}")
}

/// `mb_strimwidth($value, 0, $width, '', 'UTF-8')`: the longest start at most `limit` wide.
fn strimwidth(value: &str, limit: usize) -> &str {
    let mut total = 0;
    for (index, character) in value.char_indices() {
        total += char_width(character);
        if total > limit {
            return &value[..index];
        }
    }

    value
}

fn width(value: &str) -> usize {
    value.chars().map(char_width).sum()
}

/// `mb_strwidth` of one character: 2 for the ranges PHP 8.4's mbstring counts as wide.
fn char_width(character: char) -> usize {
    let code = u32::from(character);
    if WIDE
        .binary_search_by(|&(start, end)| {
            if end < code {
                std::cmp::Ordering::Less
            } else if start > code {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
    {
        2
    } else {
        1
    }
}

/// `strip_tags`, for the tags a prompt may hold: `<` starting a tag, comment or processing
/// instruction runs to the next `>`; a `<` before anything else stays.
fn strip_tags(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(character) = chars.next() {
        let opens_tag = character == '<'
            && chars
                .peek()
                .is_some_and(|next| next.is_ascii_alphabetic() || matches!(next, '/' | '!' | '?'));
        if opens_tag {
            for skipped in chars.by_ref() {
                if skipped == '>' {
                    break;
                }
            }
        } else {
            out.push(character);
        }
    }

    out
}

/// The code points PHP 8.4's `mb_strwidth` counts as two wide, generated by measuring every code
/// point with it.
const WIDE: &[(u32, u32)] = &[
    (0x1100, 0x115F),
    (0x231A, 0x231B),
    (0x2329, 0x232A),
    (0x23E9, 0x23EC),
    (0x23F0, 0x23F0),
    (0x23F3, 0x23F3),
    (0x25FD, 0x25FE),
    (0x2614, 0x2615),
    (0x2630, 0x2637),
    (0x2648, 0x2653),
    (0x267F, 0x267F),
    (0x268A, 0x268F),
    (0x2693, 0x2693),
    (0x26A1, 0x26A1),
    (0x26AA, 0x26AB),
    (0x26BD, 0x26BE),
    (0x26C4, 0x26C5),
    (0x26CE, 0x26CE),
    (0x26D4, 0x26D4),
    (0x26EA, 0x26EA),
    (0x26F2, 0x26F3),
    (0x26F5, 0x26F5),
    (0x26FA, 0x26FA),
    (0x26FD, 0x26FD),
    (0x2705, 0x2705),
    (0x270A, 0x270B),
    (0x2728, 0x2728),
    (0x274C, 0x274C),
    (0x274E, 0x274E),
    (0x2753, 0x2755),
    (0x2757, 0x2757),
    (0x2795, 0x2797),
    (0x27B0, 0x27B0),
    (0x27BF, 0x27BF),
    (0x2B1B, 0x2B1C),
    (0x2B50, 0x2B50),
    (0x2B55, 0x2B55),
    (0x2E80, 0x2E99),
    (0x2E9B, 0x2EF3),
    (0x2F00, 0x2FD5),
    (0x2FF0, 0x303E),
    (0x3041, 0x3096),
    (0x3099, 0x30FF),
    (0x3105, 0x312F),
    (0x3131, 0x318E),
    (0x3190, 0x31E5),
    (0x31EF, 0x321E),
    (0x3220, 0x3247),
    (0x3250, 0xA48C),
    (0xA490, 0xA4C6),
    (0xA960, 0xA97C),
    (0xAC00, 0xD7A3),
    (0xF900, 0xFAFF),
    (0xFE10, 0xFE19),
    (0xFE30, 0xFE52),
    (0xFE54, 0xFE66),
    (0xFE68, 0xFE6B),
    (0xFF01, 0xFF60),
    (0xFFE0, 0xFFE6),
    (0x16FE0, 0x16FE4),
    (0x16FF0, 0x16FF1),
    (0x17000, 0x187F7),
    (0x18800, 0x18CD5),
    (0x18CFF, 0x18D08),
    (0x1AFF0, 0x1AFF3),
    (0x1AFF5, 0x1AFFB),
    (0x1AFFD, 0x1AFFE),
    (0x1B000, 0x1B122),
    (0x1B132, 0x1B132),
    (0x1B150, 0x1B152),
    (0x1B155, 0x1B155),
    (0x1B164, 0x1B167),
    (0x1B170, 0x1B2FB),
    (0x1D300, 0x1D356),
    (0x1D360, 0x1D376),
    (0x1F004, 0x1F004),
    (0x1F0CF, 0x1F0CF),
    (0x1F18E, 0x1F18E),
    (0x1F191, 0x1F19A),
    (0x1F200, 0x1F202),
    (0x1F210, 0x1F23B),
    (0x1F240, 0x1F248),
    (0x1F250, 0x1F251),
    (0x1F260, 0x1F265),
    (0x1F300, 0x1F320),
    (0x1F32D, 0x1F335),
    (0x1F337, 0x1F37C),
    (0x1F37E, 0x1F393),
    (0x1F3A0, 0x1F3CA),
    (0x1F3CF, 0x1F3D3),
    (0x1F3E0, 0x1F3F0),
    (0x1F3F4, 0x1F3F4),
    (0x1F3F8, 0x1F43E),
    (0x1F440, 0x1F440),
    (0x1F442, 0x1F4FC),
    (0x1F4FF, 0x1F53D),
    (0x1F54B, 0x1F54E),
    (0x1F550, 0x1F567),
    (0x1F57A, 0x1F57A),
    (0x1F595, 0x1F596),
    (0x1F5A4, 0x1F5A4),
    (0x1F5FB, 0x1F64F),
    (0x1F680, 0x1F6C5),
    (0x1F6CC, 0x1F6CC),
    (0x1F6D0, 0x1F6D2),
    (0x1F6D5, 0x1F6D7),
    (0x1F6DC, 0x1F6DF),
    (0x1F6EB, 0x1F6EC),
    (0x1F6F4, 0x1F6FC),
    (0x1F7E0, 0x1F7EB),
    (0x1F7F0, 0x1F7F0),
    (0x1F90C, 0x1F93A),
    (0x1F93C, 0x1F945),
    (0x1F947, 0x1F9FF),
    (0x1FA70, 0x1FA7C),
    (0x1FA80, 0x1FA89),
    (0x1FA8F, 0x1FAC6),
    (0x1FACE, 0x1FADC),
    (0x1FADF, 0x1FAE9),
    (0x1FAF0, 0x1FAF8),
    (0x20000, 0x2FFFD),
    (0x30000, 0x3FFFD),
];

#[cfg(test)]
mod tests {
    use super::str_limit;

    /// Expected values are what PHP 8.4's `Str::limit` returns for the same input.
    #[test]
    fn limits_strings_as_laravel_does() {
        let mellow = "Play something mellow from Sigur Rós for a rainy afternoon, please";
        let japanese = "日本語の曲を再生してください。できれば静かな曲がいいです。よろしくお願いします。";
        let cases = [
            (mellow, 50, true, "Play something mellow from Sigur Rós for a rainy..."),
            (
                mellow,
                50,
                false,
                "Play something mellow from Sigur Rós for a rainy a...",
            ),
            (
                japanese,
                50,
                true,
                "日本語の曲を再生してください。できれば静かな曲がい...",
            ),
            (
                japanese,
                50,
                false,
                "日本語の曲を再生してください。できれば静かな曲がい...",
            ),
            (
                "Play <b>loud</b> songs\nby the band   that I like the most of all bands ever made in the world",
                50,
                true,
                "Play loud songs by the band   that I like the most...",
            ),
            (
                "abcdefghij abcdefghij abcdefghij abcdefghij abcdefghi jklmn",
                50,
                true,
                "abcdefghij abcdefghij abcdefghij abcdefghij...",
            ),
            (
                "abcdefghij abcdefghij abcdefghij abcdefghij abcdef ghij",
                50,
                true,
                "abcdefghij abcdefghij abcdefghij abcdefghij abcdef...",
            ),
            (
                "Supercalifragilisticexpialidocious-supercalifragilisticexpialidocious",
                50,
                true,
                "Supercalifragilisticexpialidocious-supercalifragil...",
            ),
            (
                "Ünïcödé ünïcödé ünïcödé ünïcödé ünïcödé ünïcödé ünïcödé",
                30,
                false,
                "Ünïcödé ünïcödé ünïcödé ünïcöd...",
            ),
            ("short", 50, true, "short"),
        ];

        for (value, limit, preserve_words, expected) in cases {
            assert_eq!(str_limit(value, limit, preserve_words), expected, "{value:?}");
        }
    }
}
