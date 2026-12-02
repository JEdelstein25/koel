//! database/seeders: what `koel:init` seeds after migrating.

use laravel::db::seeder;

use crate::models::Setting;

/// DatabaseSeeder.php.
#[seeder(default)]
pub async fn database() -> laravel::Result<()> {
    setting_table().await
}

/// SettingTableSeeder.php: an empty install-wide media path.
#[seeder]
pub async fn setting_table() -> laravel::Result<()> {
    Setting::set("media_path", "", None).await
}
