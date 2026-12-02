use laravel::config::broadcasting::{Broadcasting, ConnectionConfig, Reverb};
use laravel::config::{self, Env};

/// Reads koel's `BROADCAST_CONNECTION`, which defaults to `pusher` when `PUSHER_APP_KEY` is set
/// and to `null` otherwise, and config/broadcasting.php's Reverb and Pusher defaults...
#[config::section]
fn broadcasting(env: &Env) -> Broadcasting {
    let mut broadcasting = Broadcasting::from_env(env);
    let pusher_key = env.get::<String>("PUSHER_APP_KEY");
    broadcasting.default = env
        .get("BROADCAST_CONNECTION")
        .unwrap_or_else(|| if pusher_key.is_some() { "pusher" } else { "null" }.into());

    broadcasting
        .add_connection("reverb", reverb(env))
        .add_connection("pusher", pusher(env, pusher_key.unwrap_or_default()))
        .add_connection("null", ConnectionConfig::Discard)
        // PHP lists Ably but koel doesn't ship its SDK; Rust has no Ably publisher either, so it
        // logs the broadcasts (see `log_unsupported`) instead of refusing to start.
        .add_connection("ably", ConnectionConfig::Log);

    broadcasting
}

/// Logs once at boot when `BROADCAST_CONNECTION` names Ably, which koel's Rust backend can't
/// publish to.
pub fn log_unsupported(broadcasting: &Broadcasting) {
    if broadcasting.default == "ably" {
        tracing::error!(
            "BROADCAST_CONNECTION=ably isn't supported by koel's Rust backend: broadcasts are logged, not delivered, \
             and channel subscriptions aren't signed. Use reverb or pusher instead"
        );
    }
}

fn reverb(env: &Env) -> Reverb {
    let host = env.get::<String>("REVERB_HOST").unwrap_or_else(|| "localhost".into());
    let port = env.get::<u16>("REVERB_PORT").unwrap_or(443);
    let scheme = env.get::<String>("REVERB_SCHEME").unwrap_or_else(|| "https".into());

    Reverb::new(
        env.get::<String>("REVERB_APP_ID").unwrap_or_default(),
        env.get::<String>("REVERB_APP_KEY").unwrap_or_default(),
        env.get::<String>("REVERB_APP_SECRET").unwrap_or_default(),
    )
    .endpoint(format!("{scheme}://{}:{port}", bracket_ipv6(host)))
}

/// Pusher speaks the protocol Reverb implements, so a Reverb connection publishes to it...
fn pusher(env: &Env, key: String) -> Reverb {
    let host = env.get::<String>("PUSHER_HOST").unwrap_or_else(|| {
        let cluster = env.get::<String>("PUSHER_APP_CLUSTER").unwrap_or_else(|| "mt1".into());

        format!("api-{cluster}.pusher.com")
    });
    let port = env.get::<u16>("PUSHER_PORT").unwrap_or(443);
    let scheme = env.get::<String>("PUSHER_SCHEME").unwrap_or_else(|| "https".into());

    Reverb::new(
        env.get::<String>("PUSHER_APP_ID").unwrap_or_default(),
        key,
        env.get::<String>("PUSHER_APP_SECRET").unwrap_or_default(),
    )
    .endpoint(format!("{scheme}://{}:{port}", bracket_ipv6(host)))
}

fn bracket_ipv6(host: String) -> String {
    if host.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("[{host}]")
    } else {
        host
    }
}

/// The broadcasting settings the pages hand the Vue app (base.blade.php's `window.KOEL.pusher`
/// and `reverb`), as config/broadcasting.php reads them.
#[derive(Clone, Debug, laravel::config::Section)]
pub struct ClientBroadcasting {
    #[env("PUSHER_APP_KEY")]
    pub pusher_key: Option<String>,
    #[env("PUSHER_APP_CLUSTER")]
    pub pusher_cluster: Option<String>,
    #[env("REVERB_APP_KEY")]
    pub reverb_key: Option<String>,
    #[env("REVERB_HOST")]
    pub reverb_host: Option<String>,
    #[env("REVERB_PORT", default = "443")]
    pub reverb_port: String,
    #[env("REVERB_SCHEME", default = "https")]
    pub reverb_scheme: String,
}
