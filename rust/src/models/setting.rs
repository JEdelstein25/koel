use laravel::model::{Faker, IntoCreate, create, factory, model, update};
use serde::Serialize;
use serde_json::Value;

use crate::models::Organization;

/// A row of `settings` (app/Models/Setting.php): a JSON `value` under a `key`, for one
/// organization or, with no organization, for the whole install.
#[model(morph = "App\\Models\\Setting")]
pub struct Setting {
    pub id: i64,
    pub organization_id: Option<String>,
    pub key: String,
    /// The JSON text PHP's `json` cast writes; [`Setting::get`] and [`Setting::set`] decode and
    /// encode it.
    pub value: String,
}

/// database/factories/SettingFactory.php: an install-wide setting whose value is a name.
#[factory(Setting)]
pub struct SettingFactory;

impl SettingFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Setting> {
        create!(Setting {
            key: fake.slug(),
            value: crate::helpers::json_encode(&Value::String(fake.name())),
            organization_id: None::<String>,
        })
    }
}

impl Setting {
    /// `Setting::get`: the value of `key` for `organization`, or the install-wide one.
    pub async fn get(key: &str, organization: Option<&Organization>) -> laravel::Result<Option<Value>> {
        let setting = Setting::query()
            .filter(Setting::key.eq(key))
            .filter(match organization {
                Some(organization) => Setting::organization_id.eq(&organization.id),
                None => Setting::organization_id.is_null(),
            })
            .first()
            .await?;

        Ok(setting.map(|setting| setting.decoded()).transpose()?.flatten())
    }

    /// `Setting::set`: stores `value` under `key` for `organization`, or install-wide.
    pub async fn set(key: &str, value: impl Serialize, organization: Option<&Organization>) -> laravel::Result<()> {
        let value = crate::helpers::json_encode(&serde_json::to_value(value)?);
        let organization_id = organization.map(|organization| organization.id.clone());
        let existing = Setting::query()
            .filter(Setting::key.eq(key))
            .filter(match &organization_id {
                Some(id) => Setting::organization_id.eq(id),
                None => Setting::organization_id.is_null(),
            })
            .first()
            .await?;

        match existing {
            Some(mut setting) => update!(setting { value }).await,
            None => create!(Setting {
                key,
                value,
                organization_id
            })
            .await
            .map(drop),
        }
    }

    /// The decoded value. PHP's `json` cast reads the JSON `null` as no value.
    pub fn decoded(&self) -> laravel::Result<Option<Value>> {
        Ok(Some(serde_json::from_str::<Value>(&self.value)?).filter(|value| !value.is_null()))
    }
}
