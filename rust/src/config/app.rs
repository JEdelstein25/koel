use laravel::config::app::App;
use laravel::config::{self, Env};

/// koel's config/app.php fixes the name instead of reading `APP_NAME`...
#[config::section]
fn app(env: &Env) -> App {
    App {
        name: "Koel".into(),
        ..App::from_env(env)
    }
}
