//! `model:prune` (#242): audits older than 90 days, expired invitations and, in the demo, inactive
//! demo accounts. Where PHP is present, PHP's `model:prune` and Rust's run on two copies of the
//! same data and must print the same lines and leave the same rows.

use std::path::Path;

use app::models::{Audit, User, now};
use app::testing::SharedDatabase;
use laravel::db::{self, col, values};
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::SignedDuration;
use regex::Regex;
use serde_json::Value;

fn days_ago(days: i64) -> laravel::time::civil::DateTime {
    now() - SignedDuration::from_hours(24 * days)
}

/// An audit `days` old, with `event` to find it by; returns its id.
async fn insert_audit(event: &str, days: i64) -> laravel::Result<i64> {
    db::table("audits")
        .insert(values! {
            event: event,
            auditable_type: "App\\Models\\Setting",
            auditable_id: "media_path",
            old_values: "[]",
            new_values: "[]",
            created_at: days_ago(days),
            updated_at: days_ago(days),
        })
        .await?;

    Ok(db::table("audits")
        .filter(col("event").eq(event))
        .value("id")
        .await?
        .expect("the new audit"))
}

fn demo() -> Application {
    app::testing::configure().with_env("KOEL_DEMO", "true").create()
}

#[laravel::test(app = demo)]
async fn prunes_old_audits_expired_invitations_and_inactive_demo_users(app: Application) -> laravel::Result<()> {
    let old = insert_audit("old", 91).await?;
    let recent = insert_audit("recent", 89).await?;

    let expired = create!(User::factory() { invitation_token: "expired", invited_at: days_ago(8) }).await?;
    let pending = create!(User::factory() { invitation_token: "pending", invited_at: days_ago(6) }).await?;
    let inactive = create!(User::factory() { email: "gone@demo.koel.dev" }).await?;
    let fresh = create!(User::factory() { email: "fresh@demo.koel.dev" }).await?;
    for (user, days) in [(&inactive, 8), (&fresh, 6)] {
        db::table("users")
            .filter(col("id").eq(user.id))
            .update(values! { created_at: days_ago(days) })
            .await?;
    }

    app.command("model:prune --pretend")
        .await
        .assert_successful()
        .assert_output_contains("1 [App\\Models\\Audit] records will be pruned.")
        .assert_output_contains("2 [App\\Models\\User] records will be pruned.");
    assert!(User::find(expired.id).await?.is_some());

    app.command_args(["model:prune", "--model=App\\Models\\User"])
        .await
        .assert_successful()
        .assert_output_contains("Pruning [App\\Models\\User] records.");
    assert!(Audit::find(old).await?.is_some());

    app.command("model:prune").await.assert_successful();
    for (user, kept) in [(&expired, false), (&pending, true), (&inactive, false), (&fresh, true)] {
        assert_eq!(User::find(user.id).await?.is_some(), kept, "{}", user.email);
    }
    assert!(Audit::find(old).await?.is_none());
    assert!(Audit::find(recent).await?.is_some());

    app.command_args(["model:prune", "--except=App\\Models\\Audit", "--except=App\\Models\\User"])
        .await
        .assert_successful()
        .assert_output_contains("No prunable models found.");

    Ok(())
}

fn dump_script() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/php/user_deletion.php")
}

fn prune_script() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/php/model_prune.php")
}

const COMPARED: [&str; 8] = [
    "audits",
    "users",
    "interactions",
    "playlists",
    "playlist_user",
    "model_has_roles",
    "model_has_permissions",
    "personal_access_tokens",
];

fn dump(shared: &SharedDatabase) -> laravel::Result<Value> {
    Ok(serde_json::from_str(&shared.php(&dump_script(), &[&["dump"], &COMPARED[..]].concat(), ""))?)
}

/// A seeded user: email, invitation token and days since the invitation, days since created, and
/// days since the last play.
type Seeded = (&'static str, Option<(&'static str, i64)>, i64, Option<i64>);

/// Old and new audits, an expired and a pending invitation, and demo accounts that are inactive,
/// active, too new, or match the demo domain only without regard to case, each with a role, a
/// direct permission and a playlist. Returns the users' ids by email.
async fn seed() -> laravel::Result<Vec<(String, i64)>> {
    for (event, days) in [("old", 91), ("recent", 89)] {
        insert_audit(event, days).await?;
    }

    let organization: String = db::table("organizations")
        .order_by("created_at")
        .value("id")
        .await?
        .expect("the default organization");
    let role: i64 = db::table("roles")
        .filter(col("name").eq("user"))
        .value("id")
        .await?
        .expect("the user role");
    db::table("permissions")
        .insert(values! { name: "prune test", guard_name: "web", created_at: now(), updated_at: now() })
        .await?;
    let permission: i64 = db::table("permissions")
        .filter(col("name").eq("prune test"))
        .value("id")
        .await?
        .expect("the permission");
    let song: String = db::table("songs").order_by("id").value("id").await?.expect("a song");

    let users: [Seeded; 7] = [
        ("expired@koel.test", Some(("expired-token", 8)), 30, None),
        ("pending@koel.test", Some(("pending-token", 6)), 30, None),
        ("inactive@demo.koel.dev", None, 8, Some(9)),
        ("silent@demo.koel.dev", None, 30, None),
        ("active@demo.koel.dev", None, 30, Some(2)),
        ("new@demo.koel.dev", None, 6, None),
        ("upper@DEMO.KOEL.DEV", None, 30, None),
    ];
    let mut ids = Vec::new();
    for (n, (email, invitation, created, played)) in users.into_iter().enumerate() {
        db::table("users")
            .insert(values! {
                name: email,
                email: email,
                password: "x",
                organization_id: organization.as_str(),
                public_id: format!("00000000-0000-4000-8000-0000000002{n:02}"),
                invitation_token: invitation.map(|(token, _)| token),
                invited_at: invitation.map(|(_, days)| days_ago(days)),
                created_at: days_ago(created),
                updated_at: days_ago(created),
            })
            .await?;
        let id: i64 = db::table("users")
            .filter(col("email").eq(email))
            .value("id")
            .await?
            .expect("the new user");
        db::table("model_has_roles")
            .insert(values! { role_id: role, model_type: "App\\Models\\User", model_id: id })
            .await?;
        db::table("model_has_permissions")
            .insert(values! { permission_id: permission, model_type: "App\\Models\\User", model_id: id })
            .await?;
        let playlist = format!("50000000-0000-4000-8000-0000000002{n:02}");
        db::table("playlists")
            .insert(values! { id: playlist.as_str(), name: email, description: "" })
            .await?;
        db::table("playlist_user")
            .insert(values! { playlist_id: playlist.as_str(), user_id: id, role: "owner", position: 0 })
            .await?;
        if let Some(days) = played {
            db::table("interactions")
                .insert(values! {
                    user_id: id,
                    song_id: song.as_str(),
                    play_count: 1,
                    last_played_at: days_ago(days),
                    created_at: days_ago(days),
                    updated_at: days_ago(days),
                })
                .await?;
        }
        ids.push((email.to_owned(), id));
    }

    Ok(ids)
}

/// Rust's `model:prune <options>` on `shared`, with `KOEL_DEMO` as asked: its stdout, then its
/// exit code as `[exit N]`, as the PHP script prints them.
async fn rust_prune(shared: &SharedDatabase, demo: bool, options: &[&str]) -> String {
    let app = shared
        .configure()
        .with_envs([("KOEL_DEMO", if demo { "true" } else { "false" }), ("COLUMNS", "80")])
        .create();
    let result = app.command_args([&["model:prune"], options].concat()).await;
    assert_eq!(result.error_output(), "", "model:prune {options:?} writes nothing to stderr");

    format!("{}[exit {}]", result.output(), result.exit_code())
}

/// Dot leaders follow the terminal's width, which the Rust test can't set for its own process.
fn without_leaders(output: &str) -> String {
    Regex::new(r"\.{3,}").unwrap().replace_all(output, "...").into_owned()
}

#[laravel::test]
async fn php_and_rust_prune_the_same_rows(_app: Application) -> laravel::Result<()> {
    let Some(php) = SharedDatabase::create("koel_model_prune_php") else {
        return Ok(());
    };
    let rust = SharedDatabase::create("koel_model_prune_rust").expect("PHP is present");

    let mut users = Vec::new();
    for shared in [&php, &rust] {
        users = shared.app().scope(seed).await?;
    }
    let before = dump(&rust)?;
    assert_eq!(dump(&php)?, before);

    let mut pruned_counts = Vec::new();
    for demo in [false, true] {
        let flag = if demo { "1" } else { "0" };
        // A model that isn't prunable: --pretend fails on it after the models before it, and a
        // prune finds nothing to prune in it.
        let runs: [&[&str]; 5] = [
            &["--pretend"],
            &["--pretend", "--model=\\App\\Models\\User", "--model=Nope"],
            &[
                "--pretend",
                "--model=App\\Models\\Audit",
                "--model=\\App\\Models\\Song",
                "--model=App\\Models\\User",
            ],
            &["--model=App\\Models\\Song", "--model=App\\Models\\Audit"],
            &[],
        ];
        for options in runs {
            let php_output = php.php(&prune_script(), &[&[flag], options].concat(), "");
            let rust_output = rust_prune(&rust, demo, options).await;
            assert_eq!(
                without_leaders(&rust_output),
                without_leaders(&php_output),
                "model:prune {options:?} with KOEL_DEMO={demo}"
            );
            assert_eq!(dump(&rust)?, dump(&php)?, "model:prune {options:?} with KOEL_DEMO={demo}");
            pruned_counts.push(rust_output);
        }
    }
    assert!(pruned_counts[2].contains("Call to undefined method App\\Models\\Song::prunable()"));
    assert!(pruned_counts[2].ends_with("[exit 1]"), "{}", pruned_counts[2]);
    assert!(pruned_counts[3].contains("No prunable [App\\Models\\Song] records found."));
    assert!(pruned_counts[3].contains("Pruning [App\\Models\\Audit] records."));
    assert!(pruned_counts[4].contains("Pruning [App\\Models\\User] records."), "{}", pruned_counts[4]);

    let after = dump(&rust)?;
    let has = |table: &str, column: &str, value: &str| {
        after[table].as_array().unwrap().iter().any(|row| row[column] == value)
    };
    assert!(!has("audits", "event", "old"));
    assert!(has("audits", "event", "recent"));
    for (email, id) in &users {
        let id = id.to_string();
        let kept = has("users", "email", email);
        let expected = !matches!(email.as_str(), "expired@koel.test" | "inactive@demo.koel.dev" | "silent@demo.koel.dev");
        // MariaDB's and SQLite's `like` ignore case, PostgreSQL's doesn't, on both backends.
        if email != "upper@DEMO.KOEL.DEV" {
            assert_eq!(kept, expected, "{email}");
        }
        for table in ["model_has_roles", "model_has_permissions"] {
            assert_eq!(has(table, "model_id", &id), kept, "{table} of {email}");
        }
        assert_eq!(has("playlist_user", "user_id", &id), kept, "playlists of {email}");
    }

    Ok(())
}
