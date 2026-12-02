use laravel::crypt::Encrypted;
use laravel::model::{Changes, Draft, Faker, Hooks, IntoCreate, create, factory, model};
use laravel::time::civil::DateTime;
use serde_json::{Value, json};

use crate::crypt::SerializedString;
use crate::models::now;

/// A row of `licenses` (app/Models/License.php). `key` is the license key, decrypted on load and
/// encrypted on write like `EncryptedValueCast` (`Crypt::encrypt`, which serializes it). `instance` and `meta` are JSON; read and write them with [`LicenseInstance`] and
/// [`LicenseMeta`].
#[model(hooks)]
pub struct License {
    pub id: i64,
    #[serde(skip)]
    pub key: Encrypted<SerializedString>,
    pub hash: Option<String>,
    pub instance: Option<String>,
    pub meta: Option<String>,
    pub expires_at: Option<DateTime>,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,
}

impl License {
    /// The activation, as `LicenseInstanceCast` reads it.
    pub fn decoded_instance(&self) -> Option<LicenseInstance> {
        LicenseInstance::from_column(self.instance.as_deref())
    }

    /// The customer, as `LicenseMetaCast` reads it.
    pub fn decoded_meta(&self) -> Option<LicenseMeta> {
        LicenseMeta::from_column(self.meta.as_deref())
    }

    /// The key's last segment behind asterisks, `****-1D2E3F4A5B6C` (`short_key`).
    pub fn short_key(&self) -> String {
        let key = self.key.0.as_str();
        format!("****-{}", key.rsplit_once('-').map_or(key, |(_, last)| last))
    }

    /// When the license was activated.
    pub fn activated_at(&self) -> Option<DateTime> {
        self.decoded_instance().map(|instance| instance.created_at)
    }
}

/// database/factories/LicenseFactory.php: an activated license that doesn't expire. The key is a
/// UUID.
#[factory(License)]
pub struct LicenseFactory;

impl LicenseFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<License> {
        let instance = LicenseInstance {
            id: fake.uuid().to_string(),
            name: "Koel Plus".into(),
            created_at: now(),
        };
        let meta = LicenseMeta {
            customer_id: fake.uuid().to_string(),
            customer_name: fake.name(),
            customer_email: fake.email(),
        };

        create!(License {
            key: SerializedString(fake.uuid().to_string()),
            hash: fake.alphanumeric(32),
            instance: instance.to_column(),
            meta: meta.to_column(),
            expires_at: None::<DateTime>,
            ..
        })
    }
}

impl Hooks for License {
    async fn creating(license: &mut Draft<Self>) -> laravel::Result<()> {
        // Eloquent keeps a `created_at` the caller set, as the license service does with the
        // license's own creation time.
        super::stamp_new(license, License::created, License::updated);
        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if !changes.has(Self::updated) {
            self.updated = Some(now());
        }
        Ok(())
    }
}

/// A Lemon Squeezy license instance (app/Values/License/LicenseInstance.php).
#[derive(Clone, Debug, PartialEq)]
pub struct LicenseInstance {
    pub id: String,
    pub name: String,
    /// In UTC.
    pub created_at: DateTime,
}

impl LicenseInstance {
    /// `LicenseInstanceCast::get`: `None` for an empty column or one PHP couldn't read either.
    pub fn from_column(column: Option<&str>) -> Option<Self> {
        let column = column.filter(|column| !column.is_empty() && *column != "0")?;
        let read = || -> Option<Self> {
            let json: Value = serde_json::from_str(column).ok()?;
            Some(Self {
                id: json.get("id")?.as_str()?.to_owned(),
                name: json.get("name")?.as_str()?.to_owned(),
                created_at: parse_datetime(json.get("created_at")?.as_str()?)?,
            })
        };
        let instance = read();
        if instance.is_none() {
            tracing::error!(value = column, "Failed to cast-get license instance");
        }
        instance
    }

    /// `LicenseInstanceCast::set`.
    pub fn to_column(&self) -> String {
        crate::helpers::json_encode(&json!({
            "id": self.id,
            "name": self.name,
            "created_at": self.created_at.strftime("%Y-%m-%d %H:%M:%S").to_string(),
        }))
    }
}

/// Carbon's `parse` of a Lemon Squeezy time: a plain date and time is UTC, and one with an offset
/// moves to UTC.
pub fn parse_datetime(text: &str) -> Option<DateTime> {
    if let Ok(timestamp) = text.parse::<laravel::time::Timestamp>() {
        return Some(laravel::time::tz::Offset::UTC.to_datetime(timestamp));
    }
    text.parse().ok()
}

/// A Lemon Squeezy license's customer (app/Values/License/LicenseMeta.php).
#[derive(Clone, Debug, PartialEq)]
pub struct LicenseMeta {
    pub customer_id: String,
    pub customer_name: String,
    pub customer_email: String,
}

impl LicenseMeta {
    /// `LicenseMetaCast::get`: `None` for an empty column or one PHP couldn't read either.
    pub fn from_column(column: Option<&str>) -> Option<Self> {
        let column = column.filter(|column| !column.is_empty() && *column != "0")?;
        let read = || -> Option<Self> {
            let json: Value = serde_json::from_str(column).ok()?;
            let customer_id = match json.get("customer_id")? {
                Value::String(id) => id.clone(),
                Value::Number(id) => id.to_string(),
                Value::Bool(true) => "1".into(),
                Value::Bool(false) | Value::Null => String::new(),
                _ => return None,
            };
            Some(Self {
                customer_id,
                customer_name: json.get("customer_name")?.as_str()?.to_owned(),
                customer_email: json.get("customer_email")?.as_str()?.to_owned(),
            })
        };
        let meta = read();
        if meta.is_none() {
            tracing::error!(value = column, "Failed to cast-get license meta");
        }
        meta
    }

    /// `LicenseMetaCast::set`.
    pub fn to_column(&self) -> String {
        crate::helpers::json_encode(&json!({
            "customer_id": self.customer_id,
            "customer_name": self.customer_name,
            "customer_email": self.customer_email,
        }))
    }
}
