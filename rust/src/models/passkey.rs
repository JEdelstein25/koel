use laravel::model::{BelongsTo, Changes, Draft, Faker, Hooks, IntoCreate, create, factory, model};
use laravel::time::civil::DateTime;
use serde_json::{Value, json};

use crate::models::{User, now};

/// A row of `passkeys` (laravel/passkeys' Passkey model): a WebAuthn credential of a user.
#[model(hooks)]
pub struct Passkey {
    pub id: i64,
    pub user_id: i64,
    pub name: String,
    pub credential_id: String,
    pub credential: Value,
    pub last_used_at: Option<DateTime>,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[belongs_to]
    pub user: BelongsTo<User>,
}

/// database/factories/PasskeyFactory.php. The credential ID is 43 base64url characters, the length
/// of 32 random bytes encoded unpadded.
#[factory(Passkey)]
pub struct PasskeyFactory;

impl PasskeyFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Passkey> {
        create!(Passkey {
            name: fake.words(2),
            credential_id: fake.alphanumeric(43),
            credential: json!({ "aaguid": "00000000-0000-0000-0000-000000000000" }),
            user: User::factory(),
            ..
        })
    }
}

impl Hooks for Passkey {
    async fn creating(passkey: &mut Draft<Self>) -> laravel::Result<()> {
        let now = now();
        passkey.set(Passkey::created, Some(now));
        passkey.set(Passkey::updated, Some(now));
        Ok(())
    }

    async fn updating(&mut self, _: &Changes<Self>) -> laravel::Result<()> {
        self.updated = Some(now());
        Ok(())
    }
}
