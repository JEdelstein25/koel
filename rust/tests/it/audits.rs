//! Model writes made during a request leave the audit rows owen-it/laravel-auditing leaves in PHP,
//! and writes outside a request leave none (`audit.console` is `false`).

use std::path::{Path, PathBuf};

use app::models::{Album, Artist, Audit, Organization, UlidKey, User};
use app::testing::SharedDatabase;
use laravel::foundation::ApplicationBuilder;
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use serde_json::{Value, json};

#[derive(serde::Deserialize)]
struct Rename {
    name: String,
    /// The user koel's token guard (#171) would find, which it puts in the context.
    user_id: Option<i64>,
}

fn audit_routes(route: &mut Router) {
    route.prefix("/test").group(|route| {
        route.patch(
            "/albums/{album}",
            async |Params(id): Params<String>, request: Request| -> laravel::Result<StatusCode> {
                let rename: Rename = serde_json::from_value(request.json::<Value>()?)?;
                if let Some(user_id) = rename.user_id {
                    laravel::context::add("user_id", user_id);
                }
                let mut album = Album::find_or_fail(UlidKey::new(&id)).await?;
                update!(album { raw_name: rename.name }).await?;
                Ok(StatusCode::NO_CONTENT)
            },
        );
        route.post("/users", async || -> laravel::Result<Json<Value>> {
            let organization = Organization::query().first_or_fail().await?;
            let user = create!(User {
                organization_id: &organization.id,
                name: "Audited",
                email: "audited@koel.test",
                password: "secret-password",
                invitation_token: "7b0c2a3e-0000-4000-8000-000000000009",
            })
            .await?;
            let id = user.id;
            user.delete().await?;
            Ok(Json(json!({ "id": id })))
        });
    });
}

fn with_audit_routes(app: ApplicationBuilder) -> ApplicationBuilder {
    app.with_env("APP_URL", "http://localhost").with_routing(|routing, _| {
        routing.api(audit_routes);
    })
}

fn testing() -> Application {
    with_audit_routes(app::testing::configure()).create()
}

/// The audit row as both sides print it: every column but `id` and the timestamps.
async fn audit_row(audit: &Audit) -> laravel::Result<Value> {
    Ok(json!({
        "user_type": audit.user_type,
        "user_id": audit.user_id,
        "event": audit.event,
        "auditable_type": audit.auditable_type,
        "auditable_id": audit.auditable_id,
        "old_values": audit.old_values,
        "new_values": audit.new_values,
        "url": audit.url,
        "ip_address": audit.ip_address().await?.map(|ip| ip.to_string()),
        "user_agent": audit.user_agent,
        "tags": audit.tags,
    }))
}

async fn audits() -> laravel::Result<Vec<Audit>> {
    Audit::query().order_by(Audit::id.asc()).get().await
}

#[laravel::test(app = testing)]
async fn writes_in_a_request_are_audited_and_writes_outside_one_are_not(app: Application) -> laravel::Result<()> {
    let organization = Organization::query().first_or_fail().await?;
    let owner = create!(User {
        organization_id: &organization.id,
        name: "Owner",
        email: "owner@koel.test",
    })
    .await?;
    let artist = create!(Artist {
        user_id: owner.id,
        raw_name: "Sigur Rós"
    })
    .await?;
    let album = create!(Album {
        user_id: owner.id,
        raw_name: "Takk...",
        artist: &artist,
        artist_name: artist.name(),
    })
    .await?;
    let mut renamed = album.clone();
    update!(renamed { year: 2005 }).await?;
    assert!(audits().await?.is_empty(), "a write outside a request is audited");

    app.patch(format!("/api/test/albums/{}?z=%2F&a=1+2&z=last", album.id))
        .with_ip([10, 1, 2, 3])
        .header("x-forwarded-for", "203.0.113.9")
        .header("user-agent", "Audit test/1.0")
        .json(json!({ "name": "Með suð í eyrum / við spilum endalaust", "user_id": 7 }))
        .await
        .assert_no_content();

    let audits = audits().await?;
    assert_eq!(audits.len(), 1);
    assert_eq!(
        audit_row(&audits[0]).await?,
        json!({
            "user_type": "App\\Models\\User",
            "user_id": 7,
            "event": "updated",
            "auditable_type": "album",
            "auditable_id": album.id.to_string(),
            "old_values": r#"{"name":"Takk..."}"#,
            "new_values": r#"{"name":"Me\u00f0 su\u00f0 \u00ed eyrum \/ vi\u00f0 spilum endalaust"}"#,
            "url": format!("http://localhost/api/test/albums/{}?a=1%202&z=last", album.id),
            "ip_address": "203.0.113.9",
            "user_agent": "Audit test/1.0",
            "tags": null,
        })
    );

    Ok(())
}

#[laravel::test(app = testing)]
async fn creates_and_deletes_audit_every_column_but_the_excluded_ones(app: Application) -> laravel::Result<()> {
    let id = app.post("/api/test/users").await.assert_ok().json()["id"]
        .as_i64()
        .unwrap();

    let audits = audits().await?;
    let events: Vec<&str> = audits.iter().map(|audit| audit.event.as_str()).collect();
    assert_eq!(events, ["created", "deleted"]);

    let created = &audits[0];
    let deleted = &audits[1];
    for audit in [created, deleted] {
        assert_eq!(audit.auditable_type, "App\\Models\\User");
        assert_eq!(audit.auditable_id, id.to_string());
        assert_eq!(audit.user_id, None);
        assert_eq!(audit.user_type, None);
        assert_eq!(audit.user_agent.as_deref(), Some(""));
        assert_eq!(audit.url.as_deref(), Some("http://localhost/api/test/users"));
    }
    assert_eq!(created.old_values.as_deref(), Some("[]"));
    assert_eq!(deleted.new_values.as_deref(), Some("[]"));

    // A created audit lists what PHP's create set, in its order (this one is an invitation's), and a
    // deleted one every column.
    let new = created.decoded_new_values()?.unwrap();
    let raw = created.new_values.as_deref().unwrap();
    let mut keys: Vec<&str> = new.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_by_key(|key| raw.find(&format!("\"{key}\":")));
    assert_eq!(
        keys,
        [
            "name",
            "email",
            "invited_by_id",
            "invited_at",
            "organization_id",
            "public_id",
            "subsonic_api_key",
            "subsonic_api_key_hash",
            "id",
        ]
    );
    let old = deleted.decoded_old_values()?.unwrap();
    for (key, value) in new.as_object().unwrap() {
        assert_eq!(&old[key], value, "{key}");
    }
    assert!(old.get("two_factor_secret").is_some() && old.get("deletion_requested_at").is_some());
    assert_eq!(new["id"], json!(id));
    assert_eq!(new["email"], json!("audited@koel.test"));
    assert_eq!(new["name"], json!("Audited"));
    for excluded in [
        "password",
        "remember_token",
        "invitation_token",
        "created_at",
        "updated_at",
    ] {
        assert!(old.get(excluded).is_none(), "{excluded} is audited: {old}");
    }

    Ok(())
}

fn auditing_off() -> Application {
    with_audit_routes(app::testing::configure().with_env("AUDITING_ENABLED", "false")).create()
}

#[laravel::test(app = auditing_off)]
async fn auditing_can_be_turned_off(app: Application) -> laravel::Result<()> {
    app.post("/api/test/users").await.assert_ok();
    assert!(audits().await?.is_empty());

    Ok(())
}

fn legacy_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audits/legacy.php")
}

#[laravel::test]
async fn an_album_renamed_in_a_request_is_audited_as_php_audits_it(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_audits") else {
        return Ok(());
    };
    let rust = with_audit_routes(
        shared
            .configure()
            .with_env("APP_KEY", app::testing::php_fixture_app_key()),
    )
    .create();
    let (album, original, admin) = rust
        .scope(async || {
            let album = Album::query()
                .filter(Album::raw_name.eq("Koel Testing Vol. 1"))
                .first_or_fail()
                .await?;
            let admin = User::query()
                .filter(User::email.eq("admin@koel.test"))
                .first_or_fail()
                .await?;
            Ok::<_, laravel::Error>((album.id.to_string(), album.raw_name, admin.id))
        })
        .await?;
    let name = "Ágætis byrjun / remaster \"2026\"";
    let url = format!("http://localhost/api/test/albums/{album}?z=%2F&a=1+2&z=last");

    let php: Value = serde_json::from_str(&shared.php(
        &legacy_script(),
        &[&album, name, &admin.to_string(), &url, "203.0.113.9", "Audit test/1.0"],
        "",
    ))?;

    // The same change again, from Rust...
    let actual = rust
        .scope(async || {
            let mut renamed = Album::find_or_fail(UlidKey::new(&album)).await?;
            update!(renamed {
                raw_name: original.clone()
            })
            .quietly()
            .await?;

            rust.patch(format!("/api/test/albums/{album}?z=%2F&a=1+2&z=last"))
                .with_ip([10, 1, 2, 3])
                .header("x-forwarded-for", "203.0.113.9")
                .header("user-agent", "Audit test/1.0")
                .json(json!({ "name": name, "user_id": admin }))
                .await
                .assert_no_content();

            let audit = Audit::query().order_by(Audit::id.desc()).first_or_fail().await?;
            audit_row(&audit).await
        })
        .await?;

    assert_eq!(actual, php);

    Ok(())
}

#[laravel::test(app = testing)]
async fn audits_record_the_forwarded_address_as_php_spells_it(app: Application) -> laravel::Result<()> {
    app.post("/api/test/users")
        .header("x-forwarded-for", "2001:0DB8::1, 10.0.0.5")
        .with_ip([127, 0, 0, 1])
        .await
        .assert_ok();

    // PHP's `Request::ip()` keeps the entry's text; PostgreSQL's `inet` column normalizes it.
    let expected = match laravel::db::default_connection()?.driver() {
        laravel::db::Driver::Postgres => "2001:db8::1",
        _ => "2001:0DB8::1",
    };
    let audits = audits().await?;
    assert_eq!(audits.len(), 2);
    for audit in audits {
        assert_eq!(audit.ip_address().await?.as_deref(), Some(expected));
    }

    Ok(())
}
