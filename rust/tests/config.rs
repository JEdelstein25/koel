use app::config::koel::{Koel, Streaming};
use laravel::testing::prelude::*;

fn app_with_dotenv() -> Application {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
        directory.path().join(".env"),
        [
            "APP_URL=https://music.example.com",
            "STORAGE_DRIVER=",
            "TRANSCODE_BIT_RATE=",
            "OUTPUT_BIT_RATE=192",
            "LYRICS_SERVICES=\" Genius, LRCLib ,\"",
            "SSO_DEFAULT_ROLE=Owner",
        ]
        .join("\n"),
    )
    .unwrap();

    app::configure().for_testing(directory.path()).create()
}

#[laravel::test(app = app_with_dotenv)]
async fn values_from_dotenv_and_php_defaults_both_resolve(app: Application) {
    let config = app.config();
    let koel = config.section::<Koel>();
    let streaming = config.section::<Streaming>();

    assert_eq!(config.app.url, "https://music.example.com");
    assert_eq!(config.app.name, "Koel");
    assert_eq!(config.mail.from.email(), "hello@example.com");
    assert_eq!(config.mail.from.name(), Some("Example"));
    assert_eq!(koel.storage_driver, "local");
    assert_eq!(koel.trusted_proxies, "PRIVATE_SUBNETS");
    assert_eq!(koel.lyrics_services, ["genius", "lrclib"]);
    assert_eq!(koel.sso_default_role, "user");
    assert_eq!(streaming.bitrate, 192);
    assert_eq!(streaming.transcode_timeout, 300);
}
