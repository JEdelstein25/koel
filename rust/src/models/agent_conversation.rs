use laravel::model::{BelongsTo, Changes, Draft, HasMany, Hooks, model};
use laravel::time::civil::DateTime;
use serde_json::Value;

use super::{JsonText, UuidKey};

/// A conversation with koel's AI assistant (`laravel/ai`'s `Conversation`).
#[model(hooks)]
pub struct AgentConversation {
    pub id: UuidKey,
    pub user_id: Option<i64>,
    pub title: String,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[has_many(foreign_key = "conversation_id")]
    pub messages: HasMany<AgentConversationMessage>,
}

impl Hooks for AgentConversation {
    async fn creating(conversation: &mut Draft<Self>) -> laravel::Result<()> {
        super::stamp_new(conversation, Self::created, Self::updated);
        super::writing::<Self>();

        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if !changes.has(Self::updated) {
            self.updated = Some(super::now());
        }
        super::writing::<Self>();

        Ok(())
    }
}

/// One message of an [`AgentConversation`] (`laravel/ai`'s `ConversationMessage`). The JSON
/// columns hold what `laravel/ai` stores, which has no fixed shape.
#[model(hooks)]
pub struct AgentConversationMessage {
    pub id: UuidKey,
    pub conversation_id: UuidKey,
    pub user_id: Option<i64>,
    pub agent: String,
    pub role: String,
    pub content: String,
    pub attachments: JsonText<Value>,
    pub tool_calls: JsonText<Value>,
    pub tool_results: JsonText<Value>,
    pub usage: JsonText<Value>,
    pub meta: JsonText<Value>,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[belongs_to(foreign_key = "conversation_id")]
    pub conversation: BelongsTo<AgentConversation>,
}

impl Hooks for AgentConversationMessage {
    async fn creating(message: &mut Draft<Self>) -> laravel::Result<()> {
        super::stamp_new(message, Self::created, Self::updated);
        super::writing::<Self>();

        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if !changes.has(Self::updated) {
            self.updated = Some(super::now());
        }
        super::writing::<Self>();

        Ok(())
    }
}
