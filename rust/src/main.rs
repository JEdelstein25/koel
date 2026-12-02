use std::process::ExitCode;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> ExitCode {
    let env = laravel::config::Env::from_process();

    app::configure().with_envs(app::logging::php_channel_env(&env)).run()
}
