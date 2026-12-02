use laravel::model::{Changes, Draft, Hooks, model, update};
use laravel::time::civil::DateTime;
use sha2::{Digest, Sha256};

use crate::models::{User, now};

/// A row of `personal_access_tokens` (Sanctum's PersonalAccessToken and koel's subclass). `token`
/// is the SHA-256 of the secret part of the plain-text token, and `abilities` is JSON.
#[model(hooks)]
pub struct PersonalAccessToken {
    pub id: i64,
    pub tokenable_type: String,
    pub tokenable_id: i64,
    pub name: String,
    #[serde(skip)]
    pub token: String,
    pub abilities: Option<String>,
    pub last_used_at: Option<DateTime>,
    pub expires_at: Option<DateTime>,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,
}

impl PersonalAccessToken {
    /// The `tokenable_type` of a user's tokens.
    pub const USER_TYPE: &str = "App\\Models\\User";

    /// The user's tokens.
    pub fn of(user: &User) -> laravel::db::Builder<PersonalAccessToken> {
        PersonalAccessToken::query().filter(
            PersonalAccessToken::tokenable_type.eq(Self::USER_TYPE) & PersonalAccessToken::tokenable_id.eq(user.id),
        )
    }

    /// Sanctum's `findToken`: the row of a plain-text token, `{id}|{secret}` or a bare secret.
    ///
    /// PHP hands the ID to the database as a string, so what matches depends on the engine. Every
    /// engine matches `" 7 "`, `"07"` and `"+7"` to row 7, and so does this. Only some match
    /// `"7abc"` or `"7.0"` (MySQL casts them, SQLite matches `"7.0"`, PostgreSQL fails the query);
    /// those find nothing here.
    pub async fn find_token(token: &str) -> laravel::Result<Option<PersonalAccessToken>> {
        let Some((id, secret)) = token.split_once('|') else {
            return PersonalAccessToken::first_where(PersonalAccessToken::token.eq(sha256(token))).await;
        };
        let Ok(id) = id.trim_matches(' ').parse::<i64>() else {
            return Ok(None);
        };

        Ok(PersonalAccessToken::find(id)
            .await?
            .filter(|row| constant_time_eq(row.token.as_bytes(), sha256(secret).as_bytes())))
    }

    /// The abilities the token grants, from its JSON.
    pub fn decoded_abilities(&self) -> Vec<String> {
        self.abilities
            .as_deref()
            .and_then(|json| serde_json::from_str(json).ok())
            .unwrap_or_default()
    }

    /// Sanctum's `can`.
    pub fn can(&self, ability: &str) -> bool {
        self.decoded_abilities()
            .iter()
            .any(|granted| granted == "*" || granted == ability)
    }

    /// Records a use of the token. Like koel's `save()`, it skips the write when the only change
    /// would be a `last_used_at` stored less than a minute ago.
    pub async fn touch_last_used(&mut self) -> laravel::Result<()> {
        let now = now();
        let recent = self
            .last_used_at
            .is_some_and(|last| last > now.checked_sub(laravel::time::Span::new().minutes(1)).unwrap_or(now));
        if recent {
            return Ok(());
        }

        update!(self { last_used_at: now }).await
    }
}

fn sha256(value: &str) -> String {
    Sha256::digest(value.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len() && left.iter().zip(right).fold(0, |diff, (a, b)| diff | (a ^ b)) == 0
}

impl Hooks for PersonalAccessToken {
    async fn creating(token: &mut Draft<Self>) -> laravel::Result<()> {
        let now = now();
        token.set(PersonalAccessToken::created, Some(now));
        token.set(PersonalAccessToken::updated, Some(now));
        Ok(())
    }

    async fn updating(&mut self, _: &Changes<Self>) -> laravel::Result<()> {
        self.updated = Some(now());
        Ok(())
    }
}
