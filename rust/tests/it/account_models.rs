//! The account models read what PHP wrote and write what PHP reads.
//!
//! `fixtures/account-models/php-rows.json` holds rows the legacy app wrote through its Eloquent
//! models, and each model's values as PHP's casts read them (its "view"). `account_models.php`
//! regenerates it (`php account_models.php <legacy> generate`, see that file) and, given rows
//! Rust wrote, prints PHP's view of them.

use std::net::IpAddr;
use std::path::Path;
use std::process::{Command, Stdio};

use app::crypt::SerializedString;
use app::helpers::{TestableIdentifier, Ulid};
use app::models::{
    Audit, License, LicenseInstance, LicenseMeta, Organization, Passkey, PasswordReset, Permission,
    PersonalAccessToken, Role, Setting, Theme, ThemeProperties, User, UserPreferences,
};
use laravel::db::{self, AnyRow, Values};
use laravel::hash;
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use laravel::time::civil::DateTime;
use serde_json::{Value, json};

const TABLES: [&str; 11] = [
    "organizations",
    "users",
    "model_has_roles",
    "model_has_permissions",
    "settings",
    "personal_access_tokens",
    "passkeys",
    "licenses",
    "themes",
    "audits",
    "password_resets",
];

fn fixture() -> Value {
    serde_json::from_str(include_str!("../fixtures/account-models/php-rows.json")).expect("the fixture is JSON")
}

#[laravel::test(app = app::testing::fresh_with_php_fixture_key)]
async fn rust_reads_the_account_models_php_wrote(_app: Application) -> laravel::Result<()> {
    let fixture = fixture();
    insert_rows(&fixture["rows"]).await?;

    assert_views_match(&views().await?, &fixture["views"], "PHP wrote and Rust read");

    Ok(())
}

#[laravel::test(app = app::testing::php_final_fixture)]
async fn a_user_php_made_admin_has_the_admin_role(_app: Application) -> laravel::Result<()> {
    let admin = User::query().scope(User::with_acl).find_or_fail(1).await?;
    let user = User::find_or_fail(2).await?;

    assert!(admin.has_role(Role::Admin).await?);
    assert_eq!(admin.role().await?, Role::Admin);
    assert!(admin.has_permission_to(Permission::ManageSettings).await?);
    assert!(!user.has_role(Role::Admin).await?);
    assert_eq!(user.role().await?, Role::User);
    assert!(!user.has_permission_to(Permission::ManageUsers).await?);

    // An admin passes the abilities no policy decided; a policy's answer stands.
    assert!(admin.gate_after(None).await?);
    assert!(!admin.gate_after(Some(false)).await?);
    assert!(!user.gate_after(None).await?);
    assert!(user.gate_after(Some(true)).await?);

    assert_eq!(
        admin.decoded_preferences()?.lastfm_session_key.as_deref(),
        Some("lastfm-session-key-of-admin")
    );
    assert!(hash::check("admin-password", admin.password.as_ref().unwrap()).await);

    Ok(())
}

/// Each JSON cast writes the text PHP wrote for the same value: key order, escaped `/` and
/// non-ASCII, and whole floats as integers.
#[laravel::test(app = app::testing::fresh_with_php_fixture_key)]
async fn json_casts_write_the_text_php_writes(_app: Application) -> laravel::Result<()> {
    let rows = &fixture()["rows"];

    let admin_preferences = rows["users"][0]["preferences"].as_str().unwrap();
    let written = UserPreferences::from_column(Some(admin_preferences))?.to_column()?;
    assert_eq!(
        with_secrets_decrypted(&written),
        with_secrets_decrypted(admin_preferences)
    );

    for theme in rows["themes"].as_array().unwrap() {
        let properties = theme["properties"].as_str().unwrap();
        assert_eq!(ThemeProperties::from_column(Some(properties)).to_column(), properties);
    }
    let license = &rows["licenses"][0];
    let instance = license["instance"].as_str().unwrap();
    assert_eq!(
        LicenseInstance::from_column(Some(instance)).unwrap().to_column(),
        instance
    );
    let meta = license["meta"].as_str().unwrap();
    assert_eq!(LicenseMeta::from_column(Some(meta)).unwrap().to_column(), meta);
    for setting in rows["settings"].as_array().unwrap() {
        let value = setting["value"].as_str().unwrap();
        let decoded: Value = serde_json::from_str(value)?;
        assert_eq!(app::helpers::json_encode(&decoded), value);
    }

    Ok(())
}

/// Replaces each encrypted preference with its plain text, since encrypting twice never gives
/// the same ciphertext.
fn with_secrets_decrypted(preferences: &str) -> String {
    let data: Value = serde_json::from_str(preferences).unwrap();
    let mut text = preferences.to_owned();
    for key in UserPreferences::ENCRYPTED_KEYS {
        if let Some(ciphertext) = data[key].as_str() {
            let plain = laravel::crypt::decrypt_string(ciphertext).unwrap();
            text = text.replace(ciphertext, &format!("<encrypted {plain}>"));
        }
    }
    text
}

#[laravel::test(app = app::testing::fresh_with_php_fixture_key)]
async fn php_reads_the_account_models_rust_wrote(_app: Application) -> laravel::Result<()> {
    write_account_models().await?;
    let rows = raw_rows().await?;
    // Stored the way PHP stores times, so PHP's string comparisons on SQLite still order them...
    for (table, rows) in rows.as_object().unwrap() {
        for row in rows.as_array().unwrap() {
            for (column, value) in row.as_object().unwrap() {
                if let (true, Some(time)) = (column.ends_with("_at"), value.as_str()) {
                    let php_format = time.len() == 19
                        && time.char_indices().all(|(at, c)| match at {
                            4 | 7 => c == '-',
                            10 => c == ' ',
                            13 | 16 => c == ':',
                            _ => c.is_ascii_digit(),
                        });
                    assert!(php_format, "`{table}.{column}` holds `{time}`, not PHP's `Y-m-d H:i:s`");
                }
            }
        }
    }
    let Some(legacy) = app::testing::legacy_php() else {
        return Ok(());
    };
    let rust_views = views().await?;

    let php_views = php_read(&legacy, &json!({ "rows": rows }));

    assert_views_match(&php_views, &rust_views, "Rust wrote and PHP read");

    Ok(())
}

/// Every account model, written through the Rust models.
async fn write_account_models() -> laravel::Result<()> {
    let mut organization = create!(Organization {
        id: Ulid::generate(),
        name: "Rüst Örg/x",
        slug: "rust-org"
    })
    .await?;

    let preferences = UserPreferences::default()
        .set("lastfm_session_key", json!("rust-lastfm-key"))?
        .set("volume", json!(4.5))?
        .set("albums_view_mode", json!("list"))?
        .set("podcasts_sort_order", json!("DESC"))?
        .set("home_blocks_order", json!(["most-played"]))?
        .set(
            "equalizer_presets",
            json!([{ "id": "eq-r", "name": "Rüst", "preamp": 1.0, "gains": [0, 1, 2, 3, 4, 5, 6, 7, 8, 9.5] }]),
        )?;
    let admin = create!(User {
        organization_id: &organization.id,
        name: "Rust Admin",
        email: "rust-admin@koel.test",
        password: "secret-password",
        preferences: preferences.to_column()?,
        subsonic_api_key: "rust-subsonic-key",
        subsonic_api_key_hash: "subsonic-hash",
    })
    .await?;
    admin.sync_role(Role::Admin).await?;
    organization.claim_ownership(&admin).await?;

    let invited_at: DateTime = "2026-11-29T08:30:00".parse().unwrap();
    let mut manager = create!(User {
        organization_id: &organization.id,
        name: "Rust Manager",
        email: "rust-manager@koel.test",
        invitation_token: "7b0c2a3e-0000-4000-8000-000000000002",
        invited_at,
        invited_by_id: admin.id,
        avatar: "rust-avatar.webp",
        sso_provider: "Google",
        sso_id: "google-456",
        two_factor_secret: "RUSTSECRET234567",
        two_factor_recovery_codes: vec!["rust1-codes".to_owned(), "rust2-ünï/code".to_owned()],
        two_factor_confirmed_at: invited_at,
    })
    .await?;
    manager.sync_role(Role::Manager).await?;
    update!(manager {
        name: "Rüst Mänager",
        deletion_requested_at: invited_at
    })
    .await?;

    Setting::set("rust_string", "https://example.com/ünï", Some(&organization)).await?;
    Setting::set("rust_array", json!({ "a": 1.0, "b": [true, null, 2.5] }), None).await?;
    Setting::set("rust_array", json!({ "a": 2, "b": [] }), None).await?;

    let mut token = create!(PersonalAccessToken {
        tokenable_type: PersonalAccessToken::USER_TYPE,
        tokenable_id: admin.id,
        name: "Rust token",
        token: "0b4f31a9e6c3d2b1a0f9e8d7c6b5a4938271605f4e3d2c1b0a9f8e7d6c5b4a39",
        abilities: app::helpers::json_encode(&json!(["read", "write/all"])),
    })
    .await?;
    token.touch_last_used().await?;

    create!(Passkey {
        user_id: admin.id,
        name: "Rust passkey",
        credential_id: "rust-credential",
        credential: json!({ "aaguid": "00000000-0000-0000-0000-000000000000", "publicKey": "pk/ü", "counter": 1 }),
    })
    .await?;

    create!(License {
        key: SerializedString::from("RUST-LICE-NSE-KEY/ü"),
        hash: "rust-license-hash",
        instance: LicenseInstance {
            id: "instance-r".into(),
            name: "Koel Plus".into(),
            created_at: "2025-03-04T05:06:07".parse().unwrap(),
        }
        .to_column(),
        meta: LicenseMeta {
            customer_id: "7".into(),
            customer_name: "Rüst Customer".into(),
            customer_email: "rust-customer@koel.test".into(),
        }
        .to_column(),
    })
    .await?;

    create!(Theme {
        id: Theme::new_id(),
        user_id: admin.id,
        name: "Rust Theme",
        thumbnail: "rust-thumb.webp",
        properties: ThemeProperties {
            fg_color: "#eeeeee".into(),
            bg_color: "#111111".into(),
            bg_image: "rust-bg.webp".into(),
            highlight_color: "#00ff00".into(),
            font_family: "Fira Sans".into(),
            font_size: 15.0,
        }
        .to_column(),
    })
    .await?;

    let audit = create!(Audit {
        user_type: "App\\Models\\User",
        user_id: admin.id,
        event: "created",
        auditable_type: "App\\Models\\User",
        auditable_id: manager.id.to_string(),
        old_values: "[]",
        new_values: app::helpers::json_encode(&json!({ "name": "Rüst Mänager" })),
        url: "https://koel.test/api/users",
        user_agent: "Rust",
    })
    .await?;
    audit.store_ip_address(Some("10.0.0.2".parse().unwrap())).await?;

    let reset_token = hash::make("reset-token").await?;
    create!(PasswordReset {
        email: "rust-admin@koel.test",
        token: reset_token.as_ref(),
        created: app::models::now(),
    })
    .await?;

    Ok(())
}

/// Each model's values as the Rust models read them, in the shape `account_models.php` prints.
async fn views() -> laravel::Result<Value> {
    let time = |time: Option<DateTime>| time.map(|time| time.strftime("%Y-%m-%d %H:%M:%S").to_string());

    let organizations = Organization::query()
        .filter(Organization::slug.ne(Organization::DEFAULT_SLUG))
        .order_by(Organization::id)
        .get()
        .await?
        .into_iter()
        .map(|organization| {
            json!({
                "id": organization.id,
                "name": organization.name,
                "slug": organization.slug,
                "owner_id": organization.owner_id,
                "created_at": time(organization.created),
                "updated_at": time(organization.updated),
            })
        })
        .collect::<Vec<_>>();

    let mut users = Vec::new();
    for user in User::query().scope(User::with_acl).order_by(User::id).get().await? {
        let password_matches = match &user.password {
            Some(password) => Some(hash::check("secret-password", password).await),
            None => None,
        };
        users.push(json!({
            "id": user.id,
            "organization_id": user.organization_id,
            "public_id": user.public_id,
            "name": user.name,
            "email": user.email,
            "password_matches": password_matches,
            "preferences": user.decoded_preferences()?,
            "role": user.role().await?.as_str(),
            "is_admin": user.has_role(Role::Admin).await?,
            "can_manage_users": user.has_permission_to(Permission::ManageUsers).await?,
            "invitation_token": user.invitation_token,
            "invited_at": time(user.invited_at),
            "invited_by_id": user.invited_by_id,
            "avatar": user.avatar,
            "sso_provider": user.sso_provider,
            "sso_id": user.sso_id,
            "subsonic_api_key": user.subsonic_api_key.as_deref(),
            "subsonic_api_key_hash": user.subsonic_api_key_hash,
            "two_factor_secret": user.two_factor_secret.as_deref(),
            "two_factor_recovery_codes": user.two_factor_recovery_codes.as_deref(),
            "two_factor_confirmed_at": time(user.two_factor_confirmed_at),
            "deletion_requested_at": time(user.deletion_requested_at),
            "created_at": time(user.created),
            "updated_at": time(user.updated),
        }));
    }

    let mut settings = Vec::new();
    for setting in Setting::query()
        .filter(Setting::key.ne("media_path"))
        .order_by(Setting::id)
        .get()
        .await?
    {
        let organization = match &setting.organization_id {
            Some(id) => Organization::find(id.clone()).await?,
            None => None,
        };
        settings.push(json!({
            "id": setting.id,
            "organization_id": setting.organization_id,
            "key": setting.key,
            "value": Setting::get(&setting.key, organization.as_ref()).await?,
        }));
    }

    let tokens = PersonalAccessToken::query()
        .order_by(PersonalAccessToken::id)
        .get()
        .await?
        .into_iter()
        .map(|token| {
            json!({
                "id": token.id,
                "tokenable_type": token.tokenable_type,
                "tokenable_id": token.tokenable_id,
                "name": token.name,
                "token": token.token,
                "abilities": token.decoded_abilities(),
                "can_write": token.can("write"),
                "last_used_at": time(token.last_used_at),
                "expires_at": time(token.expires_at),
                "created_at": time(token.created),
            })
        })
        .collect::<Vec<_>>();

    let passkeys = Passkey::query()
        .order_by(Passkey::id)
        .get()
        .await?
        .into_iter()
        .map(|passkey| {
            json!({
                "id": passkey.id,
                "user_id": passkey.user_id,
                "name": passkey.name,
                "credential_id": passkey.credential_id,
                "credential": passkey.credential,
                "last_used_at": time(passkey.last_used_at),
                "created_at": time(passkey.created),
            })
        })
        .collect::<Vec<_>>();

    let licenses = License::query()
        .order_by(License::id)
        .get()
        .await?
        .into_iter()
        .map(|license| {
            json!({
                "id": license.id,
                "key": license.key.0,
                "hash": license.hash,
                "instance": license.decoded_instance().map(|instance| json!({
                    "id": instance.id,
                    "name": instance.name,
                    "created_at": time(Some(instance.created_at)),
                })),
                "meta": license.decoded_meta().map(|meta| json!({
                    "customer_id": meta.customer_id,
                    "customer_name": meta.customer_name,
                    "customer_email": meta.customer_email,
                })),
                "expires_at": time(license.expires_at),
                "created_at": time(license.created),
            })
        })
        .collect::<Vec<_>>();

    let themes = Theme::query()
        .order_by(Theme::id)
        .get()
        .await?
        .into_iter()
        .map(|theme| {
            let properties = theme.decoded_properties();
            json!({
                "id": theme.id,
                "user_id": theme.user_id,
                "name": theme.name,
                "thumbnail": theme.thumbnail,
                "properties": {
                    "fg_color": properties.fg_color,
                    "bg_color": properties.bg_color,
                    "bg_image": properties.bg_image,
                    "highlight_color": properties.highlight_color,
                    "font_family": properties.font_family,
                    "font_size": properties.font_size,
                },
                "created_at": time(theme.created),
            })
        })
        .collect::<Vec<_>>();

    let mut audits = Vec::new();
    for audit in Audit::query().order_by(Audit::id).get().await? {
        audits.push(json!({
            "id": audit.id,
            "user_type": audit.user_type,
            "user_id": audit.user_id,
            "event": audit.event,
            "auditable_type": audit.auditable_type,
            "auditable_id": audit.auditable_id,
            "old_values": audit.decoded_old_values()?,
            "new_values": audit.decoded_new_values()?,
            "url": audit.url,
            "ip_address": audit.ip_address().await?.map(|ip| ip.to_string()),
            "user_agent": audit.user_agent,
            "tags": audit.tags,
            "created_at": time(audit.created),
        }));
    }

    let mut resets = Vec::new();
    for reset in PasswordReset::query().order_by(PasswordReset::email).get().await? {
        let token: laravel::hash::PasswordHash = reset.token.as_str().into();
        resets.push(json!({
            "email": reset.email,
            "token_matches": hash::check("reset-token", &token).await,
            "created_at": time(Some(reset.created)),
        }));
    }

    Ok(json!({
        "organizations": organizations,
        "users": users,
        "settings": settings,
        "personal_access_tokens": tokens,
        "passkeys": passkeys,
        "licenses": licenses,
        "themes": themes,
        "audits": audits,
        "password_resets": resets,
    }))
}

/// Compares two views table by table and row by row, with numbers compared as numbers (PHP's
/// `7.0` and Rust's `7` are the same value).
fn assert_views_match(actual: &Value, expected: &Value, direction: &str) {
    for (table, expected_rows) in expected.as_object().unwrap() {
        let expected_rows = expected_rows.as_array().unwrap();
        let actual_rows = actual[table]
            .as_array()
            .unwrap_or_else(|| panic!("no `{table}` in the view"));
        assert_eq!(
            actual_rows.len(),
            expected_rows.len(),
            "{direction}: `{table}` has a different number of rows"
        );
        for (actual_row, expected_row) in actual_rows.iter().zip(expected_rows) {
            for (column, expected_value) in expected_row.as_object().unwrap() {
                assert_eq!(
                    numbers_as_floats(&actual_row[column]),
                    numbers_as_floats(expected_value),
                    "{direction}: `{table}.{column}` differs in row {}",
                    expected_row.get("id").or_else(|| expected_row.get("email")).unwrap()
                );
            }
        }
    }
}

fn numbers_as_floats(value: &Value) -> Value {
    match value {
        Value::Number(number) => json!(number.as_f64().unwrap()),
        Value::Array(items) => Value::Array(items.iter().map(numbers_as_floats).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), numbers_as_floats(v))).collect()),
        value => value.clone(),
    }
}

/// Inserts rows from `php-rows.json`, each value bound as its column's type: times as dates and
/// times, `ip_address` as an IP address, and `credential` as JSON. An organization's owner is set
/// once its users exist.
async fn insert_rows(rows: &Value) -> laravel::Result<()> {
    for table in TABLES {
        for row in rows[table].as_array().into_iter().flatten() {
            let mut values = Values::new();
            for (column, value) in row.as_object().unwrap() {
                if column == "ip_address" {
                    continue;
                }
                let value = if table == "organizations" && column == "owner_id" {
                    &Value::Null
                } else {
                    value
                };
                values = bind(values, column, value);
            }
            db::table(table).insert(values).await?;
            if table == "audits" {
                let ip_address = row["ip_address"].as_str().map(|ip| ip.parse().unwrap());
                let audit = Audit::find_or_fail(row["id"].as_i64().unwrap()).await?;
                audit.store_ip_address(ip_address).await?;
            }
        }
    }
    for organization in rows["organizations"].as_array().into_iter().flatten() {
        let owner = organization["owner_id"].as_i64();
        let id = organization["id"].as_str().unwrap();
        db::query!("UPDATE organizations SET owner_id = {owner} WHERE id = {id}")
            .update()
            .await?;
    }

    Ok(())
}

const INTEGER_COLUMNS: [&str; 8] = [
    "id",
    "owner_id",
    "invited_by_id",
    "user_id",
    "tokenable_id",
    "model_id",
    "role_id",
    "permission_id",
];

fn bind(values: Values, column: &str, value: &Value) -> Values {
    if column.ends_with("_at") {
        let time = value.as_str().map(|time| time.parse::<DateTime>().unwrap());
        return values.set(column, time);
    }
    match column {
        "ip_address" => values.set(column, value.as_str().map(|ip| ip.parse::<IpAddr>().unwrap())),
        "credential" => values.set(column, serde_json::from_str::<Value>(value.as_str().unwrap()).unwrap()),
        _ => match value {
            Value::Number(number) => values.set(column, number.as_i64()),
            Value::Null if INTEGER_COLUMNS.contains(&column) => values.set(column, None::<i64>),
            value => values.set(column, value.as_str().map(str::to_owned)),
        },
    }
}

/// The rows of the compared tables, as `account_models.php` reads them: every row the seeders
/// didn't write, each value as the text, number or JSON its column holds.
async fn raw_rows() -> laravel::Result<Value> {
    let mut tables = serde_json::Map::new();
    for table in TABLES {
        let mut rows = Vec::new();
        for row in select_all(table).await? {
            let mut object = serde_json::Map::new();
            for (index, column) in row.column_names().into_iter().enumerate() {
                if column != "ip_address" {
                    object.insert(column.to_owned(), raw_value(&row, index));
                }
            }
            if table == "audits" {
                let audit = Audit::find_or_fail(object["id"].as_i64().unwrap()).await?;
                object.insert(
                    "ip_address".into(),
                    json!(audit.ip_address().await?.map(|ip| ip.to_string())),
                );
            }
            let seeded = (table == "organizations" && object["slug"] == Organization::DEFAULT_SLUG)
                || (table == "settings" && object["key"] == "media_path");
            if !seeded {
                rows.push(Value::Object(object));
            }
        }
        tables.insert(table.into(), Value::Array(rows));
    }

    Ok(Value::Object(tables))
}

/// A table's rows in `account_models.php`'s order, which inserts them in the order given: without
/// `ORDER BY`, PostgreSQL returns them in heap order, which the rolled-back rows of earlier runs
/// shuffle, and a user can then come before the user who invited them.
async fn select_all(table: &str) -> laravel::Result<Vec<AnyRow>> {
    let order = match table {
        "model_has_roles" => "model_id, role_id",
        "model_has_permissions" => "model_id, permission_id",
        "password_resets" => "email",
        _ => "id",
    };
    db::default_connection()?
        .query(db::sqlx::AssertSqlSafe(format!("SELECT * FROM {table} ORDER BY {order}")))
        .select()
        .await
}

/// A column's value as text PHP would read from it. On SQLite, times come back as the very text
/// Rust stored.
fn raw_value(row: &AnyRow, index: usize) -> Value {
    if let Ok(value) = row.try_get::<Option<i64>>(index) {
        return json!(value);
    }
    if let Ok(value) = row.try_get::<Option<String>>(index) {
        return json!(value);
    }
    if let Ok(value) = row.try_get::<Option<DateTime>>(index) {
        return json!(value.map(|time| time.strftime("%Y-%m-%d %H:%M:%S").to_string()));
    }
    if let Ok(value) = row.try_get::<Option<Value>>(index) {
        return json!(value.map(|json| app::helpers::json_encode(&json)));
    }
    panic!("column {index} has a type the test can't read");
}

/// PHP's view of `rows`, loaded into a SQLite database the legacy app migrates.
fn php_read(legacy: &Path, rows: &Value) -> Value {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("koel.sqlite");
    std::fs::write(&database, "").unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/account-models/account_models.php");

    let mut php = Command::new("php")
        .arg(script)
        .arg(legacy)
        .arg("read")
        .current_dir(legacy)
        .envs([
            ("DB_CONNECTION", "sqlite"),
            ("DB_DATABASE", database.to_str().unwrap()),
            ("APP_KEY", &app::testing::php_fixture_app_key()),
            ("CACHE_STORE", "array"),
            ("CACHE_DRIVER", "array"),
            ("SCOUT_DRIVER", "null"),
            ("QUEUE_CONNECTION", "sync"),
            ("BROADCAST_CONNECTION", "log"),
            ("MAIL_MAILER", "log"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut php.stdin.take().unwrap(), rows.to_string().as_bytes()).unwrap();
    let output = php.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));

    serde_json::from_slice::<Value>(&output.stdout).unwrap()["views"].clone()
}
