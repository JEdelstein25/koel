//! Subsonic podcast endpoints (#26): ports of tests/Feature/Subsonic/GetPodcastsTest,
//! GetNewestPodcastsTest, RefreshPodcastsTest, CreatePodcastChannelTest and
//! DeletePodcastChannelTest. PHP mocks PodcastService for refreshing and subscribing; here the feeds
//! are faked over HTTP and every host resolves to a public address.

use std::net::IpAddr;
use std::path::Path;

use app::jobs::DeletePodcastIfNoSubscribers;
use app::models::{JsonText, Podcast, PodcastState, PodcastUser, Song, User, now};
use app::services::network::{Lookup, Network, Resolver};
use app::services::podcast_service;
use app::values::EpisodeMetadata;
use laravel::http::client;
use laravel::model::create;
use laravel::queue;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use laravel::time::civil::DateTime;
use serde_json::Value;

const CHANNEL_KEYS: [&str; 5] = ["id", "url", "title", "coverArt", "status"];
const EPISODE_KEYS: [&str; 12] = [
    "id",
    "streamId",
    "channelId",
    "parent",
    "isDir",
    "title",
    "duration",
    "created",
    "publishDate",
    "status",
    "type",
    "isVideo",
];

#[derive(Clone)]
struct PublicNetwork;

impl Resolver for PublicNetwork {
    fn lookup<'a>(&'a self, _host: &'a str) -> Lookup<'a> {
        Box::pin(async { Ok(vec!["93.184.215.14".parse::<IpAddr>().unwrap()]) })
    }
}

/// Before the fixture feed's dates, so a refresh syncs it.
fn long_ago() -> DateTime {
    now().checked_sub(3650.days()).unwrap()
}

fn podcast_fixture() -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/podcast.xml")).unwrap()
}

async fn get(app: &Application, endpoint: &str, user: &User, query: &str) -> TestResponse {
    let key = user.subsonic_api_key.as_deref().expect("new users get a key");
    app.get(format!("/rest/{endpoint}.view?f=json&apiKey={key}&{query}"))
        .await
}

fn payload(response: &TestResponse) -> Value {
    response.assert_ok();
    response.json()["subsonic-response"].clone()
}

fn assert_ok(response: &TestResponse) -> Value {
    let payload = payload(response);
    assert_eq!(payload["status"], "ok", "{payload}");
    payload
}

fn assert_error_code(response: &TestResponse, code: u16) {
    let payload = payload(response);
    assert_eq!(payload["status"], "failed", "{payload}");
    assert_eq!(payload["error"]["code"], code, "{payload}");
}

fn assert_keys(item: &Value, keys: &[&str]) {
    for key in keys {
        assert!(item.get(key).is_some(), "{key} missing from {item}");
    }
}

async fn subscribe(user: &User, podcast: &Podcast) -> laravel::Result<()> {
    create!(PodcastUser {
        user_id: user.id,
        podcast: podcast,
        state: JsonText(PodcastState::default()),
    })
    .await?;

    Ok(())
}

async fn subscribed_podcast(user: &User) -> laravel::Result<Podcast> {
    let podcast = Podcast::factory().create().await?;
    subscribe(user, &podcast).await?;

    Ok(podcast)
}

async fn is_subscribed(user: &User, podcast: &Podcast) -> laravel::Result<bool> {
    podcast_service::subscribed(user, &podcast.id.to_string()).await
}

#[laravel::test]
async fn get_podcasts_lists_subscribed_podcasts(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let subscribed = subscribed_podcast(&user).await?;
    subscribed_podcast(&User::factory().create().await?).await?;

    let payload = assert_ok(&get(&app, "getPodcasts", &user, "includeEpisodes=false").await);

    let channels = payload["podcasts"]["channel"].as_array().unwrap();
    assert_eq!(channels.len(), 1);
    assert_keys(&channels[0], &CHANNEL_KEYS);
    assert_eq!(channels[0]["id"], subscribed.id.to_string());
    assert!(channels[0].get("episode").is_none());
    Ok(())
}

#[laravel::test]
async fn get_podcasts_includes_episodes_by_default(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let podcast = subscribed_podcast(&user).await?;
    create!(Song::factory().as_episode() { podcast: &podcast }).await?;

    let payload = assert_ok(&get(&app, "getPodcasts", &user, "").await);

    let episodes = payload["podcasts"]["channel"][0]["episode"].as_array().unwrap();
    assert_eq!(episodes.len(), 1);
    assert_keys(&episodes[0], &EPISODE_KEYS);
    Ok(())
}

#[laravel::test]
async fn get_podcasts_filters_to_a_single_channel_by_id(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let target = subscribed_podcast(&user).await?;
    subscribed_podcast(&user).await?;

    let payload = assert_ok(&get(&app, "getPodcasts", &user, &format!("id={}&includeEpisodes=false", target.id)).await);

    let channels = payload["podcasts"]["channel"].as_array().unwrap();
    assert_eq!(channels.len(), 1);
    assert_eq!(channels[0]["id"], target.id.to_string());
    Ok(())
}

/// The fields PHP's resource computes: a feed's pub date in its own offset, the suffix of a URL
/// with a query, an untitled episode's file name, the rounded length.
#[laravel::test]
async fn get_podcasts_renders_episodes_as_php_does(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let podcast = create!(Podcast::factory() { description: "", image: "" }).await?;
    subscribe(&user, &podcast).await?;
    let metadata = EpisodeMetadata {
        pub_date: Some("Tue, 08 Jan 2019 01:15:00 -0530".to_owned()),
        ..EpisodeMetadata::default()
    };
    create!(Song::factory().as_episode() {
        podcast: &podcast,
        raw_title: "",
        path: "https://example.com/shows/episode-9.m4a?token=a.b",
        length: 12.5,
        file_size: 123_i64,
        mime_type: "audio/mp4",
        episode_metadata: metadata,
    })
    .await?;

    let payload = assert_ok(&get(&app, "getPodcasts", &user, "").await);

    let channel = &payload["podcasts"]["channel"][0];
    assert!(channel.get("description").is_none() && channel.get("originalImageUrl").is_none());
    let rendered = &channel["episode"][0];
    // The file name, `pathinfo(PATHINFO_FILENAME)` of the URL, query and all.
    assert_eq!(rendered["title"], "episode-9.m4a?token=a");
    // `pathinfo(PATHINFO_EXTENSION)` of the URL: after its last dot, in the query.
    assert_eq!(rendered["suffix"], "b");
    assert_eq!(rendered["duration"], 13);
    assert_eq!(rendered["size"], 123);
    assert_eq!(rendered["contentType"], "audio/mp4");
    assert_eq!(rendered["publishDate"], "2019-01-08T01:15:00-05:30");
    assert_eq!(rendered["coverArt"], podcast.id.to_string());
    Ok(())
}

#[laravel::test]
async fn get_podcasts_validates_its_parameters(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    assert_error_code(&get(&app, "getPodcasts", &user, "id=a&id=b").await, 10);
    assert_error_code(&get(&app, "getPodcasts", &user, "id[x]=a").await, 10);
    Ok(())
}

#[laravel::test]
async fn get_newest_podcasts_returns_the_newest_episodes_across_subscriptions(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let first = subscribed_podcast(&user).await?;
    let second = subscribed_podcast(&user).await?;
    create!(Song::factory().as_episode() {
        podcast: &first,
        created: now().checked_sub(2.days()).unwrap(),
        raw_title: "Older episode",
    })
    .await?;
    let newer = create!(Song::factory().as_episode() {
        podcast: &second,
        created: now().checked_sub(1.hour()).unwrap(),
        raw_title: "Newer episode",
    })
    .await?;

    let payload = assert_ok(&get(&app, "getNewestPodcasts", &user, "").await);

    let episodes = payload["newestPodcasts"]["episode"].as_array().unwrap();
    assert_eq!(episodes.len(), 2);
    assert_keys(&episodes[0], &EPISODE_KEYS);
    assert_eq!(episodes[0]["id"], newer.id.to_string());
    Ok(())
}

#[laravel::test]
async fn get_newest_podcasts_excludes_other_users_subscriptions(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let others = subscribed_podcast(&User::factory().create().await?).await?;
    create!(Song::factory().as_episode() { podcast: &others }).await?;

    let payload = assert_ok(&get(&app, "getNewestPodcasts", &user, "").await);

    // An empty list is stripped from the response, as PHP's `stripNulls` leaves an empty array.
    assert!(payload["newestPodcasts"]["episode"].as_array().is_none_or(Vec::is_empty));
    Ok(())
}

#[laravel::test]
async fn get_newest_podcasts_respects_count(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let podcast = subscribed_podcast(&user).await?;
    for _ in 0..5 {
        create!(Song::factory().as_episode() { podcast: &podcast }).await?;
    }

    let count = |query: &'static str| {
        let app = &app;
        let user = &user;
        async move {
            assert_ok(&get(app, "getNewestPodcasts", user, query).await)["newestPodcasts"]["episode"]
                .as_array()
                .map_or(0, Vec::len)
        }
    };

    assert_eq!(count("count=2").await, 2);
    // `(int)` casts, as PHP's request does before `min:1`.
    assert_eq!(count("count=3.9").await, 3);
    assert_eq!(count("count=1e1").await, 5);
    assert_eq!(count("count=4abc").await, 4);
    assert_eq!(count("count=3&count=9").await, 1);
    for query in ["count=0", "count=", "count=-2", "count=abc"] {
        assert_error_code(&get(&app, "getNewestPodcasts", &user, query).await, 10);
    }
    Ok(())
}

#[laravel::test]
async fn refresh_podcasts_refreshes_subscribed_podcasts(app: Application) -> laravel::Result<()> {
    app.swap(Network::with_resolver(PublicNetwork));
    let user = User::factory().create().await?;
    let first = create!(Podcast::factory() { url: "https://example.com/a.xml", last_synced_at: long_ago() }).await?;
    let second = create!(Podcast::factory() { url: "https://example.com/b.xml", last_synced_at: long_ago() }).await?;
    subscribe(&user, &first).await?;
    subscribe(&user, &second).await?;
    let http = client::fake()
        .with("example.com/a.xml", podcast_fixture())
        .with("example.com/b.xml", podcast_fixture())
        .prevent_stray_requests();

    assert_ok(&get(&app, "refreshPodcasts", &user, "").await);

    for path in ["/a.xml", "/b.xml"] {
        http.assert_sent(|request| app::testing::sent_path(request).ends_with(path));
    }
    let episodes = |podcast: &Podcast| Song::query().filter(Song::podcast_id.eq(podcast.id.clone())).count();
    assert!(episodes(&first).await? > 0);
    assert!(episodes(&second).await? > 0);
    Ok(())
}

#[laravel::test]
async fn refresh_podcasts_swallows_failures_and_keeps_going(app: Application) -> laravel::Result<()> {
    app.swap(Network::with_resolver(PublicNetwork));
    let user = User::factory().create().await?;
    let broken = create!(Podcast::factory() { url: "https://example.com/broken.xml", last_synced_at: long_ago() }).await?;
    let working = create!(Podcast::factory() { url: "https://example.com/working.xml", last_synced_at: long_ago() }).await?;
    subscribe(&user, &broken).await?;
    subscribe(&user, &working).await?;
    let _http = client::fake()
        .with("example.com/broken.xml", "not a feed")
        .with("example.com/working.xml", podcast_fixture())
        .prevent_stray_requests();

    assert_ok(&get(&app, "refreshPodcasts", &user, "").await);

    let episodes = Song::query()
        .filter(Song::podcast_id.eq(working.id.clone()))
        .count()
        .await?;
    assert!(episodes > 0);
    Ok(())
}

#[laravel::test]
async fn create_podcast_channel_subscribes_the_user_to_the_feed(app: Application) -> laravel::Result<()> {
    app.swap(Network::with_resolver(PublicNetwork));
    let _http = client::fake()
        .with("example.com/feed.rss", podcast_fixture())
        .prevent_stray_requests();
    let user = User::factory().create().await?;

    assert_ok(&get(&app, "createPodcastChannel", &user, "url=https://example.com/feed.rss").await);

    let podcast = Podcast::query()
        .filter(Podcast::url.eq("https://example.com/feed.rss"))
        .first()
        .await?
        .expect("the podcast was added");
    assert!(is_subscribed(&user, &podcast).await?);
    Ok(())
}

#[laravel::test]
async fn create_podcast_channel_rejects_bad_urls_with_code_10(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    for query in [
        "url=not-a-real-url",
        "",
        "url=",
        "url=http://127.0.0.1/internal/feed.rss",
        "url=ftp://example.com/feed.rss",
        "url[]=https://example.com/feed.rss",
    ] {
        assert_error_code(&get(&app, "createPodcastChannel", &user, query).await, 10);
    }
    assert_eq!(Podcast::query().count().await?, 0);
    Ok(())
}

#[laravel::test]
async fn delete_podcast_channel_unsubscribes_from_a_subscribed_podcast(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let user = User::factory().create().await?;
    let podcast = subscribed_podcast(&user).await?;

    assert_ok(&get(&app, "deletePodcastChannel", &user, &format!("id={}", podcast.id)).await);

    assert!(!is_subscribed(&user, &podcast).await?);
    queue.assert_pushed_where::<DeletePodcastIfNoSubscribers>(|job| job.podcast_id == podcast.id);
    Ok(())
}

#[laravel::test]
async fn delete_podcast_channel_unknown_id_returns_code_70(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    assert_error_code(&get(&app, "deletePodcastChannel", &user, "id=nonexistent-id").await, 70);
    assert_error_code(&get(&app, "deletePodcastChannel", &user, "").await, 10);
    Ok(())
}

#[laravel::test]
async fn delete_podcast_channel_of_another_users_podcast_returns_code_70(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let other = User::factory().create().await?;
    let podcast = subscribed_podcast(&other).await?;

    assert_error_code(&get(&app, "deletePodcastChannel", &user, &format!("id={}", podcast.id)).await, 70);

    assert!(is_subscribed(&other, &podcast).await?);
    Ok(())
}

fn with_sync_queue() -> Application {
    app::testing::configure().with_env("QUEUE_CONNECTION", "sync").create()
}

/// On the sync queue, PHP's doubly registered `DeletePodcastIfNoSubscribers` deletes the podcast of
/// its last subscriber and then fails to load it: code 70, after the deletion. With another
/// subscriber the podcast stays and the answer is ok.
#[laravel::test(app = with_sync_queue)]
async fn delete_podcast_channel_of_the_last_subscriber_on_the_sync_queue(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let other = User::factory().create().await?;
    let shared = subscribed_podcast(&user).await?;
    subscribe(&other, &shared).await?;
    let own = subscribed_podcast(&user).await?;

    assert_ok(&get(&app, "deletePodcastChannel", &user, &format!("id={}", shared.id)).await);
    assert!(Podcast::find(shared.id.clone()).await?.is_some());

    assert_error_code(&get(&app, "deletePodcastChannel", &user, &format!("id={}", own.id)).await, 70);
    assert!(Podcast::find(own.id.clone()).await?.is_none());
    Ok(())
}
