//! `broadcasting.auth` (routes/api.base.php), PHP's `Broadcast::auth`.

use laravel::broadcast::Channels;
use laravel::config::broadcasting::ConnectionConfig;
use laravel::http::{Response, header};
use laravel::prelude::*;

/// `broadcasting.auth`: signs subscriptions to the channels in `super::channels` with the default
/// broadcast connection's credentials, as PHP's `Broadcast::auth` does.
pub async fn auth(mut request: Request) -> laravel::Result<Response> {
    let config = laravel::config();
    // PHP's log and null broadcasters sign nothing and answer an empty `200`...
    if !matches!(
        config.broadcasting.connection(&config.broadcasting.default),
        Ok(ConnectionConfig::Reverb(_))
    ) {
        return Ok(Response::new((
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            "",
        )));
    }

    // ...and the Pusher broadcaster (Reverb's too) refuses a request without a channel before
    // anything else.
    request.load_input().await?;
    if request
        .parse::<Subscription>()
        .is_ok_and(|subscription| subscription.channel_name.is_none())
    {
        return Err(laravel::abort(403));
    }

    let mut channels = Channels::default();
    crate::routes::channels::routes(&mut channels);

    let mut response = Response::from_http(axum::handler::Handler::call(channels, request.into_http(), ()).await);
    // Laravel Rust sends grants with `no-store`; PHP sends its default.
    if response.headers().contains_key(header::CACHE_CONTROL) {
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-cache, private"),
        );
    }

    Ok(response)
}

#[laravel::input]
struct Subscription {
    channel_name: Option<String>,
}
