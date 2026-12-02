use app::config::integrations::{ITunes, ListenBrainz, MusicBrainz, Ticketmaster};
use app::config::koel::{Koel, Streaming};
use laravel::config::database::Source;
use laravel::db::sqlx::mysql::MySqlSslMode;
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

fn app_with_ssl_ca() -> Application {
    app::configure()
        .for_testing(tempfile::tempdir().unwrap().path())
        .with_envs([
            ("DB_CONNECTION", "sqlite"),
            ("MYSQL_ATTR_SSL_CA", "/etc/ssl/koel-ca.pem"),
        ])
        .create()
}

#[laravel::test(app = app_with_ssl_ca)]
async fn every_php_connection_is_defined_and_mysql_ssl_ca_verifies_the_server(app: Application) {
    let config = app.config();
    let connections = &config.database.connections;
    let ssl_mode = |name: &str| match &connections[name].source {
        Source::MySql(options) | Source::MariaDb(options) => options.get_ssl_mode(),
        _ => panic!("`{name}` isn't a MySQL connection"),
    };

    assert_eq!(
        connections.keys().map(String::as_str).collect::<Vec<_>>(),
        [
            "mariadb",
            "mysql",
            "mysql-ci",
            "pgsql",
            "pgsql-ci",
            "sqlite",
            "sqlite-e2e",
            "sqlite-persistent"
        ]
    );
    assert!(matches!(ssl_mode("mysql"), MySqlSslMode::VerifyCa));
    assert!(matches!(ssl_mode("mariadb"), MySqlSslMode::VerifyCa));
    assert!(matches!(ssl_mode("mysql-ci"), MySqlSslMode::Preferred));
}

fn app_with_service_env() -> Application {
    app::configure()
        .for_testing(tempfile::tempdir().unwrap().path())
        .with_envs([
            ("DB_CONNECTION", "sqlite"),
            ("TICKETMASTER_DEFAULT_COUNTRY_CODE", ""),
            ("USE_ITUNES", "false"),
        ])
        .create()
}

/// config/koel.php's `services`: `?: 'US'` treats an empty country code as unset.
#[laravel::test(app = app_with_service_env)]
async fn integration_services_read_php_env_vars_and_defaults(app: Application) {
    let config = app.config();

    assert_eq!(config.section::<Ticketmaster>().default_country_code, "US");
    assert!(!config.section::<ITunes>().enabled);
    assert_eq!(config.section::<ITunes>().affiliate_id, "1000lsGu");
    assert!(config.section::<MusicBrainz>().enabled);
    assert_eq!(
        config.section::<ListenBrainz>().endpoint,
        "https://api.listenbrainz.org"
    );
}
