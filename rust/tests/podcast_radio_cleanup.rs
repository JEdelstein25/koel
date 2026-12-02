//! What deleting a user does to their podcasts and radio stations (#231). Ports
//! tests/Unit/Listeners/DeletePodcastIfNoSubscribersTest.php and the unsubscribe case of
//! tests/Integration/Services/Podcast/PodcastServiceTest.php, and, where PHP is present, checks that
//! PHP's `UserObserver::deleting` steps leave the same rows as Rust's on the same data.

use std::path::Path;

use app::jobs::DeletePodcastIfNoSubscribers;
use app::models::{JsonText, Podcast, PodcastState, PodcastUser, RadioStation, Song, User, UuidKey};
use app::services::{podcast_service, radio_service};
use app::testing::SharedDatabase;
use laravel::db;
use laravel::model::create;
use laravel::queue;
use laravel::storage;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

async fn subscribe(user: &User, podcast: &Podcast) -> laravel::Result<()> {
    create!(PodcastUser {
        user_id: user.id,
        podcast: podcast,
        state: JsonText(PodcastState::default()),
    })
    .await?;

    Ok(())
}

async fn podcast_with_episodes(id: &str, title: &str) -> laravel::Result<Podcast> {
    let podcast = create!(Podcast::factory() {
        id: UuidKey::new(id),
        title: title,
    })
    .await?;
    for index in 0..2 {
        create!(Song::factory().as_episode() {
            podcast: &podcast,
            episode_guid: format!("{title}-{index}"),
        })
        .await?;
    }

    Ok(podcast)
}

async fn episode_count(podcast: &Podcast) -> laravel::Result<u64> {
    Song::query()
        .filter(Song::podcast_id.eq(podcast.id.clone()))
        .count()
        .await
}

async fn exists(podcast: &Podcast) -> laravel::Result<bool> {
    Ok(Podcast::find(podcast.id.clone()).await?.is_some())
}

#[laravel::test]
async fn a_podcast_nobody_subscribes_to_is_deleted_with_its_episodes(_app: Application) -> laravel::Result<()> {
    let podcast = podcast_with_episodes("01936d6e-0000-7000-8000-000000000001", "Lonely").await?;

    DeletePodcastIfNoSubscribers {
        podcast_id: podcast.id.clone(),
    }
    .dispatch_sync()
    .await?;

    assert!(!exists(&podcast).await?);
    assert_eq!(episode_count(&podcast).await?, 0);

    Ok(())
}

#[laravel::test]
async fn a_podcast_someone_subscribes_to_stays(_app: Application) -> laravel::Result<()> {
    let podcast = podcast_with_episodes("01936d6e-0000-7000-8000-000000000002", "Loved").await?;
    subscribe(&User::factory().create().await?, &podcast).await?;

    DeletePodcastIfNoSubscribers {
        podcast_id: podcast.id.clone(),
    }
    .dispatch_sync()
    .await?;

    assert!(exists(&podcast).await?);
    assert_eq!(episode_count(&podcast).await?, 2);

    Ok(())
}

#[laravel::test]
async fn unsubscribing_removes_the_subscription_and_queues_the_check(_app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let podcast = Podcast::factory().create().await?;
    let user = User::factory().create().await?;
    subscribe(&user, &podcast).await?;

    podcast_service::unsubscribe_user_from_podcast(&user, &podcast).await?;

    let subscribed = PodcastUser::query()
        .filter(PodcastUser::user_id.eq(user.id) & PodcastUser::podcast_id.eq(podcast.id.clone()))
        .exists()
        .await?;
    assert!(!subscribed);
    queue.assert_pushed_where::<DeletePodcastIfNoSubscribers>(|job| job.podcast_id == podcast.id);
    // The podcast itself waits for the queued check.
    assert!(exists(&podcast).await?);

    Ok(())
}

#[laravel::test]
async fn unsubscribing_from_all_keeps_podcasts_others_still_follow(_app: Application) -> laravel::Result<()> {
    let leaver = User::factory().create().await?;
    let stayer = User::factory().create().await?;
    let shared = podcast_with_episodes("01936d6e-0000-7000-8000-000000000003", "Shared").await?;
    let solo = podcast_with_episodes("01936d6e-0000-7000-8000-000000000004", "Solo").await?;
    let unrelated = podcast_with_episodes("01936d6e-0000-7000-8000-000000000005", "Unrelated").await?;
    subscribe(&leaver, &shared).await?;
    subscribe(&leaver, &solo).await?;
    subscribe(&stayer, &shared).await?;

    podcast_service::unsubscribe_user_from_all_podcasts(&leaver).await?;

    assert!(exists(&shared).await?);
    assert_eq!(episode_count(&shared).await?, 2);
    assert!(!exists(&solo).await?);
    assert_eq!(episode_count(&solo).await?, 0);
    // Only podcasts the user left are checked: one nobody subscribed to before stays.
    assert!(exists(&unrelated).await?);
    let subscribers: Vec<i64> = PodcastUser::query()
        .get()
        .await?
        .into_iter()
        .map(|row| row.user_id)
        .collect();
    assert_eq!(subscribers, [stayer.id]);

    Ok(())
}

#[laravel::test]
async fn deleting_a_user_s_stations_deletes_their_logos(_app: Application) -> laravel::Result<()> {
    let disk = storage::fake("images").unwrap();
    let owner = User::factory().create().await?;
    let other = User::factory().create().await?;
    for (user, logo) in [
        (&owner, "mine-1.webp"),
        (&owner, "mine-2.webp"),
        (&other, "theirs.webp"),
    ] {
        disk.put(logo, "logo").await.unwrap();
        create!(RadioStation::factory() {
            user_id: user.id,
            logo: logo,
        })
        .await?;
    }

    radio_service::delete_radio_stations_by_user(&owner).await?;

    let left: Vec<i64> = RadioStation::query()
        .get()
        .await?
        .into_iter()
        .map(|station| station.user_id)
        .collect();
    assert_eq!(left, [other.id]);
    disk.assert_missing("mine-1.webp").await;
    disk.assert_missing("mine-2.webp").await;
    disk.assert_exists("theirs.webp").await;

    Ok(())
}

const LEAVER: &str = "cleanup-leaver@koel.test";
const STAYER: &str = "cleanup-stayer@koel.test";

/// Two podcasts of the leaver's, one shared with the stayer, and two stations with logos of the
/// leaver's and one of the stayer's. Logo files are named after `side`, so both sides can share
/// the image directory. Returns the logo paths.
async fn seed_cleanup(side: &str) -> laravel::Result<Vec<std::path::PathBuf>> {
    let leaver = create!(User::factory() { email: LEAVER }).await?;
    let stayer = create!(User::factory() { email: STAYER }).await?;
    let shared = podcast_with_episodes("01936d6e-0000-7000-8000-0000000000a1", "Shared").await?;
    let solo = podcast_with_episodes("01936d6e-0000-7000-8000-0000000000a2", "Solo").await?;
    subscribe(&leaver, &shared).await?;
    subscribe(&leaver, &solo).await?;
    subscribe(&stayer, &shared).await?;

    let mut logos = Vec::new();
    for (user, name) in [(&leaver, "Leaver one"), (&leaver, "Leaver two"), (&stayer, "Stayer")] {
        let logo = format!("cleanup-{side}-{}.webp", name.replace(' ', "-").to_lowercase());
        let path = app::helpers::image_storage_path(Some(&logo), true)?.expect("a logo path");
        std::fs::write(&path, "logo")?;
        logos.push(path);
        create!(RadioStation::factory() {
            user_id: user.id,
            name: name,
            logo: logo,
        })
        .await?;
    }

    Ok(logos)
}

/// The rows the cleanup touches, keyed by what both sides share rather than generated IDs.
async fn cleanup_rows() -> laravel::Result<Value> {
    async fn rows(query: db::AnyQuery<'_>) -> laravel::Result<Value> {
        let mut rows = Vec::new();
        for row in query.select().await? {
            rows.push(json!([row.try_get::<String>(0)?, row.try_get::<Option<String>>(1)?]));
        }
        Ok(Value::Array(rows))
    }

    Ok(json!({
        "podcasts": rows(db::query!("SELECT id, title FROM podcasts ORDER BY id")).await?,
        "podcast_user": rows(db::query!(
            "SELECT podcast_user.podcast_id, users.email FROM podcast_user \
             JOIN users ON users.id = podcast_user.user_id ORDER BY podcast_user.podcast_id, users.email"
        ))
        .await?,
        "episodes": rows(db::query!(
            "SELECT podcast_id, episode_guid FROM songs WHERE podcast_id IS NOT NULL ORDER BY podcast_id, episode_guid"
        ))
        .await?,
        "radio_stations": rows(db::query!(
            "SELECT radio_stations.name, users.email FROM radio_stations \
             JOIN users ON users.id = radio_stations.user_id ORDER BY radio_stations.name, users.email"
        ))
        .await?,
    }))
}

#[laravel::test]
async fn php_and_rust_leave_the_same_rows_after_the_cleanup(_app: Application) -> laravel::Result<()> {
    let Some(php) = SharedDatabase::create("koel_user_cleanup_php") else {
        return Ok(());
    };
    let rust = SharedDatabase::create("koel_user_cleanup_rust").expect("PHP is present");

    let php_logos = php.app().scope(async || seed_cleanup("php").await).await?;
    let rust_logos = rust.app().scope(async || seed_cleanup("rust").await).await?;
    let before = rust.app().scope(async || cleanup_rows().await).await?;
    assert_eq!(php.app().scope(async || cleanup_rows().await).await?, before);

    let legacy = app::testing::legacy_php().expect("PHP and the legacy checkout");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/php/user_cleanup.php");
    php.php(&script, &[legacy.to_str().expect("a UTF-8 path"), LEAVER], "");
    rust.app()
        .scope(async || {
            let leaver = User::query().filter(User::email.eq(LEAVER)).first_or_fail().await?;
            radio_service::delete_radio_stations_by_user(&leaver).await?;
            podcast_service::unsubscribe_user_from_all_podcasts(&leaver).await
        })
        .await?;

    let after = rust.app().scope(async || cleanup_rows().await).await?;
    assert_eq!(php.app().scope(async || cleanup_rows().await).await?, after);
    assert_ne!(after, before);
    let titles: Vec<&str> = after["podcasts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row[1].as_str().filter(|title| ["Shared", "Solo"].contains(title)))
        .collect();
    assert_eq!(titles, ["Shared"]);

    for logos in [&php_logos, &rust_logos] {
        assert!(
            !logos[0].exists() && !logos[1].exists(),
            "the leaver's logos go: {logos:?}"
        );
        assert!(logos[2].exists(), "the stayer's logo stays: {}", logos[2].display());
        std::fs::remove_file(&logos[2])?;
    }

    Ok(())
}
