//! Broadcasting (#67): `POST /api/broadcasting/auth` for the channels of routes/channels.php,
//! ported from tests/Feature/BroadcastingAuthTest.php, the events the frontend listens for, and
//! a real Reverb server (`koel reverb:start`) that both backends publish to.

use std::process::{Child, Command, Stdio};
use std::time::Duration;

use app::events::{NewVersionDeployed, SongUploadDuplicated, SongUploadFailed, SongUploaded};
use app::models::User;
use app::services::token_manager;
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, KeyInit, Mac};
use laravel::broadcast;
use laravel::http::client;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::Value;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

const SOCKET: &str = "1234.5678";

/// BroadcastingAuthTest's Pusher connection.
fn on_pusher() -> Application {
    app::testing::configure()
        .with_envs([
            ("BROADCAST_CONNECTION", "pusher"),
            ("PUSHER_APP_KEY", "pusher-key"),
            ("PUSHER_APP_SECRET", "pusher-secret"),
            ("PUSHER_APP_ID", "pusher-app-id"),
            ("PUSHER_APP_CLUSTER", "eu"),
        ])
        .create()
}

/// The dev stack's log broadcaster.
fn on_log() -> Application {
    app::testing::configure()
        .with_env("BROADCAST_CONNECTION", "log")
        .create()
}

fn signature(secret: &str, signed: &str) -> String {
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(signed.as_bytes());
    mac.finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

async fn user_with_token() -> laravel::Result<(User, String)> {
    let user = User::factory().create().await?;
    let token = token_manager::create_token(&user, &["*"]).await?.plain_text_token;

    Ok((user, token))
}

fn public_id(user: &User) -> &str {
    user.public_id.as_deref().unwrap()
}

#[laravel::test(app = on_pusher)]
async fn signs_the_channels_owned_by_the_user(app: Application) -> laravel::Result<()> {
    let (user, token) = user_with_token().await?;

    for channel in [
        format!("private-user.{}", public_id(&user)),
        format!("private-koel.{}", public_id(&user)),
    ] {
        app.post("/api/broadcasting/auth")
            .token(&token)
            .form([("channel_name", channel.as_str()), ("socket_id", SOCKET)])
            .await
            .assert_ok()
            .assert_json(json!({
                "auth": format!("pusher-key:{}", signature("pusher-secret", &format!("{SOCKET}:{channel}"))),
            }));
    }

    Ok(())
}

#[laravel::test(app = on_pusher)]
async fn refuses_to_sign_another_users_channels(app: Application) -> laravel::Result<()> {
    let someone_else = User::factory().create().await?;
    let (_, token) = user_with_token().await?;

    for channel in ["user", "koel"] {
        app.post("/api/broadcasting/auth")
            .token(&token)
            .header("accept", "application/json")
            .form([
                (
                    "channel_name",
                    format!("private-{channel}.{}", public_id(&someone_else)).as_str(),
                ),
                ("socket_id", SOCKET),
            ])
            .await
            .assert_forbidden();
    }

    Ok(())
}

#[laravel::test(app = on_pusher)]
async fn answers_like_phps_pusher_broadcaster(app: Application) -> laravel::Result<()> {
    let (_, token) = user_with_token().await?;
    let auth = |form: Vec<(&'static str, &'static str)>| {
        app.post("/api/broadcasting/auth")
            .token(&token)
            .header("accept", "application/json")
            .form(form)
    };

    // `firstOrFail` on an unknown user...
    auth(vec![("channel_name", "private-user.nobody"), ("socket_id", SOCKET)])
        .await
        .assert_not_found();
    auth(vec![("channel_name", "private-koel.nobody"), ("socket_id", SOCKET)])
        .await
        .assert_forbidden();
    // No channel, a public one, or one routes/channels.php doesn't define...
    auth(vec![("socket_id", SOCKET)]).await.assert_forbidden();
    auth(vec![("channel_name", "koel"), ("socket_id", SOCKET)])
        .await
        .assert_forbidden();
    auth(vec![("channel_name", "private-playlists.1"), ("socket_id", SOCKET)])
        .await
        .assert_forbidden();

    // Guests get koel's 401...
    app.post("/api/broadcasting/auth")
        .header("accept", "application/json")
        .form([("channel_name", "private-koel.nobody"), ("socket_id", SOCKET)])
        .await
        .assert_unauthorized()
        .assert_json(json!({ "error": "Unauthenticated." }));

    Ok(())
}

#[laravel::test(app = on_log)]
async fn the_log_broadcaster_signs_nothing(app: Application) -> laravel::Result<()> {
    let (user, token) = user_with_token().await?;

    let response = app
        .post("/api/broadcasting/auth")
        .token(&token)
        .form([
            ("channel_name", format!("private-user.{}", public_id(&user)).as_str()),
            ("socket_id", SOCKET),
        ])
        .await;
    response.assert_ok();
    assert_eq!(response.text(), "");

    Ok(())
}

#[laravel::test]
async fn events_broadcast_under_the_names_the_frontend_listens_for(_app: Application) -> laravel::Result<()> {
    let broadcasts = broadcast::fake();

    NewVersionDeployed { build: "abc123".into() }.dispatch().await?;
    SongUploaded::new(
        "owner-id",
        json!({ "id": "song" }),
        json!({ "id": 1 }),
        Some("key".into()),
    )
    .dispatch()
    .await?;
    SongUploadFailed::new("uploader-id", "key", "Unsupported file type")
        .dispatch()
        .await?;
    SongUploadDuplicated::new("uploader-id", "key", json!({ "id": 7 }))
        .dispatch()
        .await?;

    for (name, channel, payload) in [
        ("app.updated", "koel", json!({ "build": "abc123" })),
        (
            "song.uploaded",
            "private-user.owner-id",
            json!({ "song": { "id": "song" }, "album": { "id": 1 }, "upload_key": "key" }),
        ),
        (
            "song.upload_failed",
            "private-user.uploader-id",
            json!({ "upload_key": "key", "message": "Unsupported file type" }),
        ),
        (
            "song.upload_duplicated",
            "private-user.uploader-id",
            json!({ "upload_key": "key", "duplicate": { "id": 7 } }),
        ),
    ] {
        let records = broadcasts.broadcast_named(name);
        assert_eq!(records.len(), 1, "{name}");
        assert_eq!(records[0].channels, [channel], "{name}");
        assert_eq!(records[0].payload, payload, "{name}");
    }

    Ok(())
}

/// Pusher's REST API is the one Reverb implements, so the Pusher connection publishes to
/// `api-{cluster}.pusher.com` with the request pusher-php-server signs.
#[laravel::test(app = on_pusher)]
async fn publishes_to_pusher_as_pusher_php_server_does(_app: Application) -> laravel::Result<()> {
    let http = client::fake().with("*", 200).prevent_stray_requests();

    SongUploadFailed::new("uploader-id", "key", "Nope").dispatch().await?;

    http.assert_sent_count(1);
    http.assert_sent(|request| {
        let query = app::testing::sent_query(request);
        let body: Value = serde_json::from_slice(request.body()).unwrap();
        let canonical = format!(
            "auth_key=pusher-key&auth_timestamp={}&auth_version=1.0&body_md5={}",
            query["auth_timestamp"], query["body_md5"]
        );

        app::testing::sent_path(request) == "https://api-eu.pusher.com/apps/pusher-app-id/events"
            && body
                == json!({
                    "name": "song.upload_failed",
                    "channels": ["private-user.uploader-id"],
                    "data": r#"{"upload_key":"key","message":"Nope"}"#,
                })
            && query["auth_signature"]
                == signature(
                    "pusher-secret",
                    &format!("POST\n/apps/pusher-app-id/events\n{canonical}"),
                )
    });

    Ok(())
}

// ------------------------------------------------------------------------- a real Reverb server

const APP_ID: &str = "koel-test";
const KEY: &str = "koel-test-key";
const SECRET: &str = "koel-test-secret";

/// `koel reverb:start` on a free port. A shell holds it and stops it once the test process exits
/// and closes the shell's stdin, even after a failed test.
struct ReverbServer {
    port: u16,
    _shell: Child,
}

static REVERB: std::sync::OnceLock<ReverbServer> = std::sync::OnceLock::new();

impl ReverbServer {
    #[expect(clippy::zombie_processes, reason = "the shell lives until the test process exits")]
    fn get() -> &'static Self {
        REVERB.get_or_init(|| {
            let port = std::net::TcpListener::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap()
                .port();
            let shell = Command::new("sh")
                .args([
                    "-c",
                    r#""$0" reverb:start --host 127.0.0.1 --port "$1" >/dev/null & server=$!; read _; kill $server"#,
                    env!("CARGO_BIN_EXE_koel"),
                    &port.to_string(),
                ])
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .envs([
                    ("REVERB_APP_ID", APP_ID),
                    ("REVERB_APP_KEY", KEY),
                    ("REVERB_APP_SECRET", SECRET),
                ])
                .stdin(Stdio::piped())
                .spawn()
                .unwrap();

            for _ in 0..100 {
                if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                    return Self { port, _shell: shell };
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            panic!("reverb:start didn't listen on {port}");
        })
    }

    fn env(&self) -> Vec<(&'static str, String)> {
        vec![
            ("BROADCAST_CONNECTION", "reverb".into()),
            ("REVERB_APP_ID", APP_ID.into()),
            ("REVERB_APP_KEY", KEY.into()),
            ("REVERB_APP_SECRET", SECRET.into()),
            ("REVERB_HOST", "127.0.0.1".into()),
            ("REVERB_PORT", self.port.to_string()),
            ("REVERB_SCHEME", "http".into()),
        ]
    }
}

/// An app that broadcasts to [`ReverbServer`].
fn on_reverb() -> Application {
    let reverb = ReverbServer::get();
    app::testing::configure()
        .with_envs(reverb.env().iter().map(|(key, value)| (*key, value.as_str())))
        .create()
}

/// A Pusher-protocol client, as pusher-js speaks to Reverb.
struct Client {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    socket_id: String,
}

impl Client {
    async fn connect(port: u16) -> Self {
        let (socket, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/app/{KEY}?protocol=7"))
            .await
            .unwrap();
        let mut client = Self {
            socket,
            socket_id: String::new(),
        };
        let established = client.event("pusher:connection_established").await;
        client.socket_id = established["data"]["socket_id"].as_str().unwrap().to_owned();

        client
    }

    async fn send(&mut self, message: Value) {
        self.socket.send(Message::text(message.to_string())).await.unwrap();
    }

    /// The next message named `name`, with its `data` decoded, skipping others.
    async fn event(&mut self, name: &str) -> Value {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let Some(Ok(Message::Text(text))) = self.socket.next().await else {
                    continue;
                };
                let mut message: Value = serde_json::from_str(&text).unwrap();
                if message["event"] == name {
                    if let Some(data) = message["data"].as_str() {
                        message["data"] = serde_json::from_str(data).unwrap_or(Value::String(data.into()));
                    }
                    return message;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no {name} arrived"))
    }

    async fn subscribe(&mut self, channel: &str, auth: Option<String>) {
        self.send(json!({ "event": "pusher:subscribe", "data": { "channel": channel, "auth": auth } }))
            .await;
        let succeeded = self.event("pusher_internal:subscription_succeeded").await;
        assert_eq!(succeeded["channel"], channel);
    }

    /// Signs the subscription with koel's endpoint, as Echo does.
    async fn authorize(&self, app: &Application, token: &str, channel: &str) -> TestResponse {
        app.post("/api/broadcasting/auth")
            .token(token)
            .header("accept", "application/json")
            .form([("channel_name", channel), ("socket_id", self.socket_id.as_str())])
            .await
    }
}

/// #67's acceptance: a client subscribes to its user channel with a valid token and is refused
/// another user's, events broadcast from Rust and from PHP both arrive, and two clients exchange a
/// client event on the remote-control channel.
#[laravel::test(app = on_reverb)]
async fn both_backends_broadcast_through_the_rust_reverb_server(app: Application) -> laravel::Result<()> {
    let reverb = ReverbServer::get();
    {
        let someone_else = User::factory().create().await?;
        let (user, token) = user_with_token().await?;
        let user_channel = format!("private-user.{}", public_id(&user));
        let remote_control = format!("private-koel.{}", public_id(&user));

        let mut browser = Client::connect(reverb.port).await;
        let grant = browser.authorize(&app, &token, &user_channel).await.assert_ok().json();
        browser
            .subscribe(&user_channel, Some(grant["auth"].as_str().unwrap().into()))
            .await;
        browser
            .authorize(&app, &token, &format!("private-user.{}", public_id(&someone_else)))
            .await
            .assert_forbidden();
        // Reverb itself refuses a subscription signed for another socket...
        browser
            .send(json!({ "event": "pusher:subscribe", "data": { "channel": remote_control, "auth": grant["auth"] } }))
            .await;
        assert_eq!(browser.event("pusher:error").await["data"]["code"], 4009);
        browser.subscribe("koel", None).await;

        SongUploadFailed::new(public_id(&user), "upload-1", "Unsupported file type")
            .dispatch()
            .await?;
        let event = browser.event("song.upload_failed").await;
        assert_eq!(event["channel"], user_channel);
        assert_eq!(
            event["data"],
            json!({ "upload_key": "upload-1", "message": "Unsupported file type" })
        );

        NewVersionDeployed {
            build: "rust-build".into(),
        }
        .dispatch()
        .await?;
        assert_eq!(
            browser.event("app.updated").await["data"],
            json!({ "build": "rust-build" })
        );

        if let Some(legacy) = app::testing::legacy_php() {
            let php = |code: &str| {
                let output = Command::new("php")
                    .args(["artisan", "tinker", "--execute", code])
                    .current_dir(&legacy)
                    .envs(reverb.env())
                    .output()
                    .unwrap();
                assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
                String::from_utf8(output.stdout).unwrap()
            };

            php(r#"broadcast(new App\Events\NewVersionDeployed("php-build"));"#);
            assert_eq!(
                browser.event("app.updated").await["data"],
                json!({ "build": "php-build" })
            );

            // PHP's Pusher SDK signs the subscription Rust signs, so either backend's grant works...
            let php_grant = php(&format!(
                r#"echo (new Pusher\Pusher("{KEY}", "{SECRET}", "{APP_ID}"))->authorizeChannel("{remote_control}", "{}");"#,
                browser.socket_id
            ));
            let rust_grant = browser
                .authorize(&app, &token, &remote_control)
                .await
                .assert_ok()
                .json();
            assert_eq!(serde_json::from_str::<Value>(php_grant.trim())?, rust_grant);
        }

        // Two of the user's devices on the remote-control channel...
        let mut phone = Client::connect(reverb.port).await;
        for client in [&mut browser, &mut phone] {
            let grant = client.authorize(&app, &token, &remote_control).await.assert_ok().json();
            client
                .subscribe(&remote_control, Some(grant["auth"].as_str().unwrap().into()))
                .await;
        }
        phone
            .send(json!({ "event": "client-playback:toggle", "channel": remote_control, "data": { "playing": true } }))
            .await;
        let event = browser.event("client-playback:toggle").await;
        assert_eq!(event["channel"], remote_control);
        assert_eq!(event["data"], json!({ "playing": true }));
    }

    Ok(())
}
