use laravel::config::session::{Driver, Session};
use laravel::config::{self, Env};

/// The session only the Google and OpenID Connect routes start, to keep their OAuth state between
/// the redirect and the callback, as Socialite keeps it in PHP's session, and the demo's new session
/// and index, for the demo account. It lives in an encrypted
/// cookie of its own, whatever `SESSION_DRIVER` says (PHP's sessions aren't readable here, and the
/// cookie needs no table), under a name that isn't PHP's `koel_session`, which PHP's pages keep.
#[config::section]
fn session(env: &Env) -> Session {
    Session {
        driver: Driver::Cookie,
        cookie: "koel_rust_session".into(),
        ..Session::from_env(env)
    }
}
