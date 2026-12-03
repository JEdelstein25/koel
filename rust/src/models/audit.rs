use laravel::db::{self, Condition, Driver};
use laravel::model::{Changes, Draft, Hooks, model};
use laravel::time::civil::DateTime;
use serde_json::Value;

use crate::models::now;

/// A row of `audits` (owen-it/laravel-auditing's Audit, koel's subclass): one change to an
/// auditable model. `old_values` and `new_values` are JSON objects of the changed attributes, and
/// `user_type` and `auditable_type` hold PHP class names or morph aliases.
///
/// `ip_address` isn't a field: it's `inet` on PostgreSQL, which Laravel Rust can neither bind text
/// to nor decode, so [`Audit::ip_address`] and [`Audit::store_ip_address`] read
/// and write it with SQL that converts it there.
#[model(hooks)]
pub struct Audit {
    pub id: i64,
    pub user_type: Option<String>,
    pub user_id: Option<i64>,
    pub event: String,
    pub auditable_type: String,
    pub auditable_id: String,
    pub old_values: Option<String>,
    pub new_values: Option<String>,
    pub url: Option<String>,
    pub user_agent: Option<String>,
    pub tags: Option<String>,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,
}

impl Audit {
    /// The audits `model:prune` deletes: those older than 90 days.
    pub fn is_prunable() -> Condition {
        let cutoff = now()
            .checked_sub(laravel::time::Span::new().days(90))
            .expect("90 days ago is a valid time");

        Audit::created.lt(cutoff)
    }

    /// The address the change came from, as stored (PostgreSQL's `inet` normalizes its spelling).
    pub async fn ip_address(&self) -> laravel::Result<Option<String>> {
        let id = self.id;
        let text = match db::default_connection()?.driver() {
            Driver::Postgres => {
                db::query!("SELECT host(ip_address) FROM audits WHERE id = {id}")
                    .scalar::<String>()
                    .await?
            }
            _ => {
                db::query!("SELECT ip_address FROM audits WHERE id = {id}")
                    .scalar::<String>()
                    .await?
            }
        };

        Ok(text)
    }

    /// Stores the address the change came from, spelled as PHP's `Request::ip()` spells it.
    pub async fn store_ip_address(&self, ip_address: Option<&str>) -> laravel::Result<()> {
        let id = self.id;
        let text = ip_address.map(str::to_owned);
        match db::default_connection()?.driver() {
            Driver::Postgres => {
                db::query!("UPDATE audits SET ip_address = CAST({text} AS inet) WHERE id = {id}")
                    .update()
                    .await?
            }
            _ => {
                db::query!("UPDATE audits SET ip_address = {text} WHERE id = {id}")
                    .update()
                    .await?
            }
        };

        Ok(())
    }

    /// The decoded `old_values`.
    pub fn decoded_old_values(&self) -> laravel::Result<Option<Value>> {
        decode(self.old_values.as_deref())
    }

    /// The decoded `new_values`.
    pub fn decoded_new_values(&self) -> laravel::Result<Option<Value>> {
        decode(self.new_values.as_deref())
    }
}

/// PHP's `json` cast: no value for `NULL` or the JSON `null`.
fn decode(column: Option<&str>) -> laravel::Result<Option<Value>> {
    Ok(column
        .map(serde_json::from_str::<Value>)
        .transpose()?
        .filter(|value| !value.is_null()))
}

impl Hooks for Audit {
    async fn creating(audit: &mut Draft<Self>) -> laravel::Result<()> {
        let now = now();
        audit.set(Audit::created, Some(now));
        audit.set(Audit::updated, Some(now));
        Ok(())
    }

    async fn updating(&mut self, _: &Changes<Self>) -> laravel::Result<()> {
        self.updated = Some(now());
        Ok(())
    }
}
