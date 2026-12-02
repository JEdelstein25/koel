//! Deleting a user (#183): `DELETE api/users/{user}` and its `api/user` alias, the `DeleteUser`
//! job, and the cleanup `UserObserver::deleting` runs first. Ports the delete cases of
//! tests/Feature/UserTest.php and, where PHP is present, compares the rows PHP's delete leaves on a
//! copy of the same database.

use std::path::Path;
use std::sync::Arc;

use app::enums::Edition;
use app::jobs::DeleteUser;
use app::models::*;
use app::services::license::LicenseStatus;
use app::services::{token_manager, user_service};
use app::testing::SharedDatabase;
use laravel::db::{self, col, values};
use laravel::model::create;
use laravel::queue;
use laravel::storage;
use laravel::testing::prelude::*;
use serde_json::Value;

fn without_php() -> Application {
    app::testing::configure()
        .with_env("KOEL_LEGACY_URL", "http://127.0.0.1:9")
        .create()
}

/// A queue and broadcaster that make koel's `Dispatcher` queue jobs instead of running them.
fn queueing() -> Application {
    app::testing::configure()
        .with_envs([
            ("KOEL_LEGACY_URL", "http://127.0.0.1:9"),
            ("QUEUE_CONNECTION", "database"),
            ("BROADCAST_CONNECTION", "reverb"),
            ("REVERB_APP_ID", "koel"),
            ("REVERB_APP_KEY", "koel-reverb-key"),
            ("REVERB_APP_SECRET", "koel-reverb-secret"),
        ])
        .create()
}

async fn token(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

async fn exists(user: &User) -> laravel::Result<bool> {
    Ok(User::find(user.id).await?.is_some())
}

async fn count(table: &str, column: &str, value: impl Into<db::Value<'static>>) -> u64 {
    db::table(table).filter(col(column).eq(value)).count().await.unwrap()
}

#[laravel::test(app = without_php)]
async fn admin_deletes_a_user(app: Application) -> laravel::Result<()> {
    // adminDeletesUser, on both routes
    let admin = User::factory().admin().create().await?;
    for path in ["users", "user"] {
        let user = User::factory().create().await?;
        app.delete(format!("/api/{path}/{}", user.public_id.as_deref().unwrap()))
            .token(token(&admin).await?)
            .header("accept", "application/json")
            .await
            .assert_no_content();
        assert!(!exists(&user).await?, "api/{path}");
    }

    Ok(())
}

#[laravel::test(app = queueing)]
async fn a_deleted_user_is_locked_out_before_the_job_runs(app: Application) -> laravel::Result<()> {
    // deletedUserIsLockedOutBeforeTheDeletionJobRuns
    let queue = queue::fake();
    let admin = User::factory().admin().create().await?;
    let user = User::factory().create().await?;
    let composite = token_manager::create_composite_token(&user).await?;

    app.delete(format!("/api/users/{}", user.public_id.as_deref().unwrap()))
        .token(token(&admin).await?)
        .header("accept", "application/json")
        .await
        .assert_no_content();

    queue.assert_pushed_where::<DeleteUser>(|job| job.user_id == user.id);
    let pending = User::find_or_fail(user.id).await?;
    assert!(pending.deletion_requested_at.is_some());
    assert_eq!(count("personal_access_tokens", "tokenable_id", user.id).await, 0);
    app.get("/api/data")
        .token(composite.token)
        .header("accept", "application/json")
        .await
        .assert_unauthorized();

    Ok(())
}

#[laravel::test]
async fn the_job_deletes_the_user_and_skips_one_already_gone(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    DeleteUser { user_id: user.id }.dispatch_sync().await?;
    assert!(!exists(&user).await?);
    DeleteUser { user_id: user.id }.dispatch_sync().await?;

    Ok(())
}

#[laravel::test(app = without_php)]
async fn deleting_takes_the_user_policy(app: Application) -> laravel::Result<()> {
    let admin = User::factory().admin().create().await?;
    let manager = User::factory().manager().create().await?;
    let regular = User::factory().create().await?;
    let outsider = create!(User::factory() {
        organization: Organization::factory().create().await?,
    })
    .await?;

    // selfDeletionNotAllowed, adminCannotDeleteUserOfAnotherOrganization, a regular user, and a
    // manager deleting an admin.
    for (actor, target) in [
        (&admin, &admin),
        (&admin, &outsider),
        (&regular, &manager),
        (&manager, &admin),
    ] {
        app.delete(format!("/api/users/{}", target.public_id.as_deref().unwrap()))
            .token(token(actor).await?)
            .header("accept", "application/json")
            .await
            .assert_forbidden();
        let target = User::find_or_fail(target.id).await?;
        assert!(target.deletion_requested_at.is_none());
    }

    app.delete("/api/users/00000000-0000-4000-8000-000000000000")
        .token(token(&admin).await?)
        .header("accept", "application/json")
        .await
        .assert_not_found();
    app.delete(format!("/api/users/{}", regular.public_id.as_deref().unwrap()))
        .header("accept", "application/json")
        .await
        .assert_unauthorized();
    assert!(exists(&regular).await?);

    Ok(())
}

/// The issue's acceptance case: a user with favorites, playlists, songs, a station, a podcast
/// subscription, a role and an avatar is deleted with all of it, in both editions, while the other
/// users keep theirs and the scanned songs go to the oldest other admin.
#[laravel::test(app = without_php)]
async fn deleting_a_user_takes_their_data_and_leaves_others(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("images")?;
    let admin = User::factory().admin().create().await?;
    for edition in [Edition::Community, Edition::Plus] {
        app.swap_as(Arc::new(edition) as Arc<dyn LicenseStatus>);
        let keeper = User::factory().create().await?;
        let gone = create!(User::factory() { avatar: "gone-avatar.webp" }).await?;
        disk.put("gone-avatar.webp", "avatar").await?;
        for user in [&gone, &keeper] {
            user.sync_role(Role::User).await?;
        }

        let scanned = create!(Song::factory() { owner_id: gone.id }).await?;
        let uploaded = create!(Song::factory() {
            owner_id: gone.id,
            path: format!("/nonexistent/__KOEL_UPLOADS_${}__/gone.mp3", gone.public_id.as_deref().unwrap()),
        })
        .await?;
        let keepers_song = create!(Song::factory() { owner_id: keeper.id }).await?;

        let podcast = Podcast::factory().create().await?;
        for user in [&gone, &keeper] {
            create!(Favorite::factory() {
                user_id: user.id,
                favoriteable_id: keepers_song.id.to_string(),
            })
            .await?;
            Playlist::factory().owned_by(user).create().await?;
            create!(RadioStation::factory() { user_id: user.id }).await?;
            create!(PodcastUser {
                user_id: user.id,
                podcast: &podcast,
                state: JsonText(PodcastState::default()),
            })
            .await?;
        }

        app.delete(format!("/api/users/{}", gone.public_id.as_deref().unwrap()))
            .token(token(&admin).await?)
            .header("accept", "application/json")
            .await
            .assert_no_content();

        assert!(!exists(&gone).await?, "{edition:?}");
        for (table, column) in [
            ("favorites", "user_id"),
            ("playlist_user", "user_id"),
            ("radio_stations", "user_id"),
            ("podcast_user", "user_id"),
            ("model_has_roles", "model_id"),
            ("songs", "owner_id"),
        ] {
            assert_eq!(count(table, column, gone.id).await, 0, "{table} of the deleted user ({edition:?})");
            assert_eq!(count(table, column, keeper.id).await, 1, "{table} of the keeper ({edition:?})");
        }
        assert!(Song::find(uploaded.id.clone()).await?.is_none());
        assert_eq!(Song::find_or_fail(scanned.id.clone()).await?.owner_id, Some(admin.id));
        assert!(Podcast::find(podcast.id.clone()).await?.is_some());
        disk.assert_missing("gone-avatar.webp").await;
    }

    Ok(())
}

fn legacy_script() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/php/user_deletion.php")
}

/// Gives gone@ (seeded by #232's script) one more of everything the deletion cleans up: a scanned
/// song, an upload whose file doesn't exist, a radio station, a podcast subscription and a role.
async fn seed_more(gone: i64) -> laravel::Result<()> {
    let public_id: String = db::table("users")
        .filter(col("id").eq(gone))
        .value("public_id")
        .await?
        .expect("gone@'s public id");
    let songs: Vec<String> = db::table("songs").order_by("id").pluck("id").await?;
    db::table("songs")
        .filter(col("id").eq(songs[3].as_str()))
        .update(values! { owner_id: gone })
        .await?;
    db::table("songs")
        .filter(col("id").eq(songs[4].as_str()))
        .update(values! {
            owner_id: gone,
            path: format!("/nonexistent/__KOEL_UPLOADS_${public_id}__/gone.mp3"),
        })
        .await?;
    db::table("radio_stations")
        .insert(values! {
            id: "01kbradio00000000000000001",
            user_id: gone,
            name: "Gone radio",
            url: "https://example.com/stream",
            description: "",
            is_public: false,
        })
        .await?;
    let podcast: String = db::table("podcasts").order_by("id").value("id").await?.expect("the fixture podcast");
    db::table("podcast_user")
        .insert(values! { user_id: gone, podcast_id: podcast, state: "{}" })
        .await?;
    let role: i64 = db::table("roles")
        .filter(col("name").eq("user"))
        .value("id")
        .await?
        .expect("the user role");
    db::table("model_has_roles")
        .insert(values! { role_id: role, model_type: "App\\Models\\User", model_id: gone })
        .await?;

    Ok(())
}

const COMPARED: [&str; 16] = [
    "users",
    "songs",
    "albums",
    "artists",
    "playlists",
    "playlist_user",
    "playlist_song",
    "favorites",
    "interactions",
    "themes",
    "radio_stations",
    "podcasts",
    "podcast_user",
    "model_has_roles",
    "model_has_permissions",
    "personal_access_tokens",
];

fn dump(shared: &SharedDatabase) -> laravel::Result<Value> {
    Ok(serde_json::from_str(&shared.php(&legacy_script(), &[&["dump"], &COMPARED[..]].concat(), ""))?)
}

#[laravel::test]
async fn php_and_rust_leave_the_same_rows(_app: Application) -> laravel::Result<()> {
    let Some(php) = SharedDatabase::create("koel_delete_user_php") else {
        return Ok(());
    };
    let rust = SharedDatabase::create("koel_delete_user_rust").expect("PHP is present");

    let mut gone = 0;
    for shared in [&php, &rust] {
        let ids: Value = serde_json::from_str(&shared.php(&legacy_script(), &["seed", "0"], ""))?;
        gone = ids["gone"].as_i64().expect("gone@'s id");
        shared.app().scope(async || seed_more(gone).await).await?;
    }
    let before = dump(&rust)?;
    assert_eq!(dump(&php)?, before);

    let deleted: Value = serde_json::from_str(&php.php(&legacy_script(), &["delete", &gone.to_string()], ""))?;
    assert_eq!(deleted["error"], Value::Null);
    rust.app()
        .scope(async || user_service::schedule_user_deletion(User::find_or_fail(gone).await?).await)
        .await?;

    let after = dump(&rust)?;
    assert_eq!(dump(&php)?, after);
    assert_ne!(after, before);
    let gone = gone.to_string();
    for (table, column) in [
        ("users", "id"),
        ("radio_stations", "user_id"),
        ("podcast_user", "user_id"),
        ("model_has_roles", "model_id"),
        ("songs", "owner_id"),
    ] {
        let kept = after[table].as_array().unwrap().iter().any(|row| row[column] == gone.as_str());
        assert!(!kept, "{table} kept a row of gone@");
    }

    Ok(())
}
