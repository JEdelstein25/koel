//! The podcast REST API: ports of tests/Feature/PodcastEpisodeTest.php, EpisodeTest.php,
//! RatePodcastTest.php, AddPodcastFromApplePodcastsTest.php, the podcast half of
//! DisableablePodcastsAndRadioTest.php and KoelPlus/GuestTest's podcast case, plus
//! PodcastController's and UnsubscribeFromPodcastController's answers, against faked feeds and a
//! resolver that answers every host with a public address.

use std::net::IpAddr;
use std::path::Path;

use app::models::{Podcast, PodcastUser, Rating, RateableType, Song, User};
use app::services::network::{Lookup, Network, Resolver};
use app::services::token_manager;
use laravel::db::{col, values};
use laravel::http::client;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const FEED_URL: &str = "https://example.com/feed.xml";

struct PublicNetwork;

impl Resolver for PublicNetwork {
    fn lookup<'a>(&'a self, _host: &'a str) -> Lookup<'a> {
        Box::pin(async { Ok(vec!["93.184.215.14".parse::<IpAddr>().unwrap()]) })
    }
}

fn feed() -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/podcast.xml")).unwrap()
}

async fn token(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

async fn get(app: &Application, path: &str, user: &User) -> laravel::Result<TestResponse> {
    Ok(app.get(path).token(token(user).await?).header("Accept", "application/json").await)
}

async fn subscribed_podcast(user: &User) -> laravel::Result<Podcast> {
    let podcast = Podcast::factory().create().await?;
    subscribe(user, &podcast).await?;

    Ok(podcast)
}

/// `$user->podcasts()->attach($podcast)`, which leaves `state` NULL.
async fn subscribe(user: &User, podcast: &Podcast) -> laravel::Result<()> {
    laravel::db::table("podcast_user")
        .insert(values! {
            user_id: user.id,
            podcast_id: podcast.id.to_string(),
            state: None::<String>,
            created_at: app::models::now(),
            updated_at: app::models::now(),
        })
        .await?;

    Ok(())
}

#[laravel::test]
async fn lists_episodes_for_a_subscribed_podcast(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let podcast = subscribed_podcast(&user).await?;
    let episode = create!(Song::factory().as_episode() { podcast_id: Some(podcast.id.clone()) }).await?;

    get(&app, &format!("/api/podcasts/{}/episodes", podcast.id), &user)
        .await?
        .assert_ok()
        .assert_json_path("0.type", "episodes")
        .assert_json_path("0.id", episode.id.as_str());

    Ok(())
}

#[laravel::test]
async fn rejects_listing_episodes_of_a_podcast_the_user_is_not_subscribed_to(app: Application) -> laravel::Result<()> {
    let podcast = Podcast::factory().create().await?;

    get(&app, &format!("/api/podcasts/{}/episodes", podcast.id), &User::factory().create().await?)
        .await?
        .assert_forbidden();

    Ok(())
}

#[laravel::test]
async fn refreshes_a_podcast_the_user_is_subscribed_to(app: Application) -> laravel::Result<()> {
    app.swap(Network::with_resolver(PublicNetwork));
    let http = client::fake().with(FEED_URL, feed()).prevent_stray_requests();
    let user = User::factory().create().await?;
    // Synced before the feed's last build, so the refresh syncs it.
    let last_synced_at: laravel::time::civil::DateTime = "2000-01-01T00:00:00".parse()?;
    let podcast = create!(Podcast::factory() { url: FEED_URL, last_synced_at: last_synced_at }).await?;
    subscribe(&user, &podcast).await?;

    get(&app, &format!("/api/podcasts/{}/episodes?refresh=true", podcast.id), &user)
        .await?
        .assert_ok();

    http.assert_sent(|request| request.url() == FEED_URL);
    assert!(
        Song::query()
            .filter(Song::podcast_id.eq(podcast.id.clone()))
            .exists()
            .await?,
        "the feed's episodes were synced"
    );

    Ok(())
}

#[laravel::test]
async fn does_not_refresh_a_podcast_the_user_is_not_subscribed_to(app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    let podcast = create!(Podcast::factory() { url: FEED_URL }).await?;

    get(&app, &format!("/api/podcasts/{}/episodes?refresh=true", podcast.id), &User::factory().create().await?)
        .await?
        .assert_forbidden();
    http.assert_sent_count(0);

    Ok(())
}

#[laravel::test]
async fn fetch_episode(app: Application) -> laravel::Result<()> {
    let episode = Song::factory().as_episode().create().await?;

    get(&app, &format!("/api/songs/{}", episode.id), &User::factory().admin().create().await?)
        .await?
        .assert_ok()
        .assert_json_path("type", "episodes")
        .assert_json_path("id", episode.id.as_str());

    Ok(())
}

#[laravel::test]
async fn refuse_an_apple_podcasts_link_without_a_public_feed(app: Application) -> laravel::Result<()> {
    app.swap(Network::with_resolver(PublicNetwork));
    let _http = client::fake()
        .with("itunes.apple.com/lookup*", json!({ "resultCount": 0, "results": [] }))
        // SafeUrl's HEAD.
        .with("podcasts.apple.com/*", "")
        .prevent_stray_requests();
    let user = User::factory().create().await?;

    app.post("/api/podcasts")
        .token(token(&user).await?)
        .json(json!({ "url": "https://podcasts.apple.com/us/podcast/exclusive/id123" }))
        .await
        .assert_unprocessable()
        .assert_json_path("errors.url.0", "Couldn't find this podcast's feed on Apple Podcasts.");

    Ok(())
}

#[laravel::test]
async fn serve_podcasts_when_enabled(app: Application) -> laravel::Result<()> {
    get(&app, "/api/podcasts", &User::factory().create().await?)
        .await?
        .assert_successful();

    Ok(())
}

fn podcasts_disabled() -> Application {
    app::testing::configure().with_env("PODCASTS_ENABLED", "false").create()
}

#[laravel::test(app = podcasts_disabled)]
async fn refuse_podcasts_when_disabled(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let podcast = subscribed_podcast(&user).await?;
    let token = token(&user).await?;

    app.get("/api/podcasts").token(&token).header("Accept", "application/json").await.assert_not_found();
    app.get(format!("/api/podcasts/{}", podcast.id))
        .token(&token)
        .header("Accept", "application/json")
        .await
        .assert_not_found();
    app.get(format!("/api/podcasts/{}/episodes", podcast.id))
        .token(&token)
        .header("Accept", "application/json")
        .await
        .assert_not_found();
    app.delete(format!("/api/podcasts/{}/subscriptions", podcast.id))
        .token(&token)
        .header("Accept", "application/json")
        .await
        .assert_not_found();
    app.post("/api/podcasts")
        .token(&token)
        .json(json!({ "url": FEED_URL }))
        .await
        .assert_not_found();
    assert!(PodcastUser::query().exists().await?, "still subscribed");

    Ok(())
}

#[laravel::test]
async fn guests_cannot_subscribe_to_podcasts(app: Application) -> laravel::Result<()> {
    app.swap(Network::with_resolver(PublicNetwork));
    let _http = client::fake().with(FEED_URL, feed()).prevent_stray_requests();
    let guest = User::factory().guest().create().await?;

    app.post("/api/podcasts")
        .token(token(&guest).await?)
        .json(json!({ "url": FEED_URL }))
        .await
        .assert_forbidden();
    assert!(!Podcast::query().exists().await?);

    Ok(())
}

#[laravel::test]
async fn subscribes_to_a_new_podcast_then_to_an_existing_one(app: Application) -> laravel::Result<()> {
    app.swap(Network::with_resolver(PublicNetwork));
    let _http = client::fake().with(FEED_URL, feed()).prevent_stray_requests();
    let (alice, bob) = (User::factory().create().await?, User::factory().create().await?);

    let created = app
        .post("/api/podcasts")
        .token(token(&alice).await?)
        .json(json!({ "url": FEED_URL }))
        .await
        .assert_created()
        .assert_json_path("type", "podcasts")
        .assert_json_path("url", FEED_URL)
        .assert_json_path("favorite", serde_json::Value::Null)
        .assert_json_path("rating", 0)
        .assert_json_path("state", json!({ "current_episode": null, "progresses": [] }))
        .json();

    // Koel has it now: 200, and the podcast as stored.
    app.post("/api/podcasts")
        .token(token(&bob).await?)
        .json(json!({ "url": FEED_URL }))
        .await
        .assert_ok()
        .assert_json_path("id", created["id"].clone());

    app.post("/api/podcasts")
        .token(token(&bob).await?)
        .json(json!({ "url": FEED_URL }))
        .await
        .assert_status(409)
        .assert_json_path("message", "You have already subscribed to this podcast.");

    // Listed with the viewer's favorite status.
    get(&app, "/api/podcasts", &bob)
        .await?
        .assert_ok()
        .assert_json_path("0.id", created["id"].clone())
        .assert_json_path("0.favorite", false);

    Ok(())
}

#[laravel::test]
async fn shows_a_podcast_only_to_its_subscribers(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let podcast = subscribed_podcast(&user).await?;

    get(&app, &format!("/api/podcasts/{}", podcast.id), &user)
        .await?
        .assert_ok()
        .assert_json_path("id", podcast.id.to_string())
        .assert_json_path("favorite", serde_json::Value::Null);

    // Admins get no pass, as in PHP.
    get(&app, &format!("/api/podcasts/{}", podcast.id), &User::factory().admin().create().await?)
        .await?
        .assert_forbidden();
    get(&app, "/api/podcasts/00000000-0000-0000-0000-000000000000", &user)
        .await?
        .assert_not_found()
        .assert_json_path(
            "message",
            "No query results for model [App\\Models\\Podcast] 00000000-0000-0000-0000-000000000000",
        );

    Ok(())
}

#[laravel::test]
async fn unsubscribes_from_a_podcast(app: Application) -> laravel::Result<()> {
    let (alice, bob) = (User::factory().create().await?, User::factory().create().await?);
    let podcast = subscribed_podcast(&alice).await?;
    subscribe(&bob, &podcast).await?;
    let path = format!("/api/podcasts/{}/subscriptions", podcast.id);

    app.delete(&path)
        .token(token(&alice).await?)
        .header("Accept", "application/json")
        .await
        .assert_ok()
        .assert_exact_json(json!([]));
    assert!(Podcast::find(podcast.id.clone()).await?.is_some(), "bob still subscribes");

    // Not subscribed: 400.
    app.delete(&path)
        .token(token(&alice).await?)
        .header("Accept", "application/json")
        .await
        .assert_status(400);

    // The last subscriber: the podcast goes, and PHP's doubly registered listener answers 404.
    app.delete(&path)
        .token(token(&bob).await?)
        .header("Accept", "application/json")
        .await
        .assert_not_found()
        .assert_json_path("message", "No query results for model [App\\Models\\Podcast].");
    assert!(Podcast::find(podcast.id.clone()).await?.is_none());
    assert!(!PodcastUser::query().exists().await?);

    Ok(())
}

// tests/Feature/RatePodcastTest.php

async fn rate(app: &Application, path: String, body: Value, user: &User) -> laravel::Result<TestResponse> {
    Ok(app.put(path).token(token(user).await?).json(body).await)
}

/// The podcast's ratings, or one user's.
async fn ratings_of(user: Option<&User>, podcast: &Podcast) -> laravel::Result<Vec<Rating>> {
    Rating::query()
        .filter(col("rateable_id").eq(podcast.id.as_str()))
        .filter(col("rateable_type").eq(RateableType::Podcast))
        .filter(user.map(|user| col("user_id").eq(user.id)))
        .get()
        .await
}

#[laravel::test]
async fn rates_a_podcast(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let podcast = subscribed_podcast(&user).await?;

    rate(&app, format!("/api/podcasts/{}/rating", podcast.id), json!({ "rating": 4 }), &user)
        .await?
        .assert_ok()
        .assert_json_path("id", podcast.id.as_str())
        .assert_json_path("rating", 4);

    let [stored] = ratings_of(Some(&user), &podcast).await?.try_into().unwrap();
    assert_eq!((stored.user_id, stored.rating), (user.id, 4));
    assert!(stored.created.is_some() && stored.updated.is_some());

    Ok(())
}

#[laravel::test]
async fn updates_an_existing_rating(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let podcast = subscribed_podcast(&user).await?;
    let path = format!("/api/podcasts/{}/rating", podcast.id);

    rate(&app, path.clone(), json!({ "rating": 2 }), &user).await?.assert_ok();
    rate(&app, path, json!({ "rating": 5 }), &user)
        .await?
        .assert_ok()
        .assert_json_path("rating", 5);
    assert_eq!(ratings_of(Some(&user), &podcast).await?.len(), 1);

    Ok(())
}

#[laravel::test]
async fn rating_zero_clears_the_existing_rating(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let podcast = subscribed_podcast(&user).await?;
    let path = format!("/api/podcasts/{}/rating", podcast.id);

    rate(&app, path.clone(), json!({ "rating": 3 }), &user).await?.assert_ok();
    rate(&app, path, json!({ "rating": 0 }), &user)
        .await?
        .assert_ok()
        .assert_json_path("rating", 0);
    assert!(ratings_of(None, &podcast).await?.is_empty());

    Ok(())
}

#[laravel::test]
async fn the_rating_persists_scoped_to_the_user(app: Application) -> laravel::Result<()> {
    let alice = User::factory().create().await?;
    let bob = User::factory().create().await?;
    let podcast = subscribed_podcast(&alice).await?;
    create!(Rating::factory() {
        user: &bob,
        rateable_id: podcast.id.to_string(),
        rateable_type: RateableType::Podcast,
        rating: 1,
    })
    .await?;

    rate(&app, format!("/api/podcasts/{}/rating", podcast.id), json!({ "rating": 5 }), &alice)
        .await?
        .assert_ok()
        .assert_json_path("rating", 5);

    assert_eq!(ratings_of(Some(&alice), &podcast).await?.first().unwrap().rating, 5);
    assert_eq!(ratings_of(Some(&bob), &podcast).await?.first().unwrap().rating, 1);

    Ok(())
}

#[laravel::test]
async fn rejects_rating_a_podcast_the_user_is_not_subscribed_to(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let podcast = Podcast::factory().create().await?;

    rate(&app, format!("/api/podcasts/{}/rating", podcast.id), json!({ "rating": 4 }), &user)
        .await?
        .assert_forbidden();
    assert!(ratings_of(None, &podcast).await?.is_empty());

    Ok(())
}

// PHP binds the podcast before validating, and before `podcasts.enabled` runs.
#[laravel::test]
async fn answers_404_before_422_for_an_unknown_podcast(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    rate(
        &app,
        "/api/podcasts/00000000-0000-0000-0000-000000000000/rating".to_owned(),
        json!({ "rating": 9 }),
        &user,
    )
    .await?
    .assert_not_found();

    Ok(())
}
