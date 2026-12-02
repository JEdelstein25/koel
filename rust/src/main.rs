use std::process::ExitCode;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> ExitCode {
    let mut env = laravel::config::Env::from_process();
    // The raw value, which `Env::get` hides when it's blank: the process's, else `.env`'s...
    let laravel_dsn = std::env::var("SENTRY_LARAVEL_DSN").ok().or_else(|| {
        env.take_dotenv()
            .into_iter()
            .find_map(|(key, value)| (key == "SENTRY_LARAVEL_DSN").then_some(value))
    });

    app::configure()
        .with_envs(app::logging::php_channel_env(&env))
        .with_envs(app::error_reporting::php_dsn_env(laravel_dsn.as_deref()))
        .run()
}
