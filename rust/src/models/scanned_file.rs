use laravel::model::{Changes, Draft, Hooks, model};
use laravel::time::civil::DateTime;

use crate::enums::ScanResultType;

/// One file a scan looked at. PHP sets `created_at` itself and never `updated_at`.
#[model(hooks)]
pub struct ScannedFile {
    pub id: i64,
    pub scan_id: String,
    pub path: String,
    pub path_hash: String,
    #[column("type")]
    #[serde(rename = "type")]
    pub kind: ScanResultType,
    pub error: Option<String>,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
}

impl Hooks for ScannedFile {
    async fn creating(_: &mut Draft<Self>) -> laravel::Result<()> {
        super::writing::<Self>();

        Ok(())
    }

    async fn updating(&mut self, _: &Changes<Self>) -> laravel::Result<()> {
        super::writing::<Self>();

        Ok(())
    }
}
