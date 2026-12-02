//! Port of tests/Integration/Services/Podcast/PodcastServiceTest.php (its unsubscribe and delete
//! cases, and DeletePodcastIfNoSubscribersTest, are in podcast_radio_cleanup.rs), against faked
//! feeds and a resolver that answers every host with a public address. Where PHP is present,
//! `php_and_rust_subscribe_to_the_same_rows` has both backends subscribe to the same feeds.

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use app::models::{Podcast, PodcastUser, Song, User, now};
use app::services::network::{Lookup, Network, Resolver};
use app::services::podcast_service::{self, PodcastError};
use app::testing::SharedDatabase;
use laravel::http::Method;
use laravel::http::client::{self, Request};
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::civil::DateTime;
use laravel::time::{Timestamp, ToSpan};
use serde_json::Value;

const FEED_URL: &str = "https://example.com/feed.xml";

/// Like the PHP tests' `FakeNetwork`: every host resolves to a public address, and each lookup is
/// recorded. IP literals are checked without a lookup, so private ones stay unsafe.
#[derive(Clone, Default)]
struct PublicNetwork {
    lookups: Arc<Mutex<Vec<String>>>,
}

impl Resolver for PublicNetwork {
    fn lookup<'a>(&'a self, host: &'a str) -> Lookup<'a> {
        self.lookups.lock().unwrap().push(host.to_owned());
        Box::pin(async { Ok(vec!["93.184.215.14".parse::<IpAddr>().unwrap()]) })
    }
}

fn public_network(app: &Application) -> PublicNetwork {
    let resolver = PublicNetwork::default();
    app.swap(Network::with_resolver(resolver.clone()));
    resolver
}

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures").join(name)
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(fixture_path(name)).unwrap()
}

fn rfc1123(time: Timestamp) -> String {
    time.strftime("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

fn days_ago(days: i64) -> DateTime {
    now().checked_sub(days.days()).unwrap()
}

fn podcast_error(error: &laravel::Error) -> &PodcastError {
    error.downcast_ref::<PodcastError>().unwrap_or_else(|| panic!("not a PodcastError: {error}"))
}

async fn episodes(podcast: &Podcast) -> laravel::Result<Vec<Song>> {
    Song::query()
        .filter(Song::podcast_id.eq(podcast.id.clone()))
        .get()
        .await
}

async fn subscribed(user: &User, podcast: &Podcast) -> laravel::Result<bool> {
    podcast_service::subscribed(user, &podcast.id.to_string()).await
}

/// A feed of untitled episodes with these GUIDs, as the PHP test builds them.
fn feed_with_guids(title: &str, guids: &[&str]) -> String {
    let items: String = guids
        .iter()
        .enumerate()
        .map(|(index, guid)| {
            format!(
                "<item><title>Episode {index}</title><guid>{guid}</guid>\
                 <enclosure url=\"https://example.com/{title}-{index}.mp3\" length=\"1\" type=\"audio/mpeg\"/></item>"
            )
        })
        .collect();

    format!("<?xml version=\"1.0\"?><rss version=\"2.0\"><channel><title>{title}</title>{items}</channel></rss>")
}

#[laravel::test]
async fn add_podcast_rejects_unsafe_url(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let error = podcast_service::add_podcast("http://127.0.0.1/feed.xml", &user)
        .await
        .unwrap_err();

    assert!(matches!(podcast_error(&error), PodcastError::FailedToParseFeed { url, .. } if url == "http://127.0.0.1/feed.xml"));
    assert_eq!(Podcast::query().count().await?, 0);

    Ok(())
}

#[laravel::test]
async fn add_podcast(app: Application) -> laravel::Result<()> {
    public_network(&app);
    let _http = client::fake().with(FEED_URL, fixture("podcast.xml")).prevent_stray_requests();
    let user = User::factory().create().await?;

    let podcast = podcast_service::add_podcast(FEED_URL, &user).await?;

    assert_eq!(podcast.url, FEED_URL);
    assert_eq!(podcast.title, "Podcast Feed Parser");
    assert_eq!(podcast.description, "Parse podcast feeds with PHP following PSP-1 Podcast RSS Standard");
    assert_eq!(podcast.image, "https://github.com/phanan.png");
    assert_eq!(podcast.author.as_deref(), Some("Phan An (phanan)"));
    assert_eq!(podcast.language, "en-US");
    assert!(!podcast.explicit);
    assert_eq!(podcast.added_by, Some(user.id));
    assert_eq!(episodes(&podcast).await?.len(), 8);
    assert!(subscribed(&user, &podcast).await?);

    Ok(())
}

#[laravel::test]
async fn store_episode_publish_dates_in_the_app_timezone(app: Application) -> laravel::Result<()> {
    public_network(&app);
    let _http = client::fake().with(FEED_URL, fixture("podcast.xml"));

    let podcast = podcast_service::add_podcast(FEED_URL, &User::factory().create().await?).await?;

    let episode = Song::query()
        .filter(Song::episode_guid.eq("BE486CAA-B3D5-4FB0-8298-EFEBE71C5982"))
        .sole()
        .await?;
    assert_eq!(episode.podcast_id.as_ref(), Some(&podcast.id));
    // Tue, 30 Apr 2019 13:00:00 EST.
    assert_eq!(episode.created.unwrap().to_string(), "2019-04-30T18:00:00");
    assert_eq!(episode.updated, episode.created);

    Ok(())
}

#[laravel::test]
async fn store_episode_sort_titles(app: Application) -> laravel::Result<()> {
    public_network(&app);
    let _http = client::fake().with(FEED_URL, fixture("podcast.xml"));

    let podcast = podcast_service::add_podcast(FEED_URL, &User::factory().create().await?).await?;

    for episode in episodes(&podcast).await? {
        assert_eq!(episode.title_sort, episode.raw_title);
        assert_eq!(episode.raw_lyrics, "");
        assert!(episode.is_public);
        assert!(episode.path.starts_with("http://example.com/podcasts/"));
        assert!(episode.path_hash.is_none(), "PHP's insert() runs no observer");
    }

    Ok(())
}

#[laravel::test]
async fn add_podcast_from_an_apple_podcasts_link(app: Application) -> laravel::Result<()> {
    public_network(&app);
    let http = client::fake()
        .with(
            "itunes.apple.com/lookup*",
            json!({ "resultCount": 1, "results": [{ "feedUrl": FEED_URL }] }),
        )
        .with(FEED_URL, fixture("podcast.xml"))
        .prevent_stray_requests();

    let podcast = podcast_service::add_podcast(
        "https://podcasts.apple.com/us/podcast/podcast-feed-parser/id917918570",
        &User::factory().create().await?,
    )
    .await?;

    assert_eq!(podcast.url, FEED_URL);
    http.assert_sent(|request| request.url().contains("id=917918570"));

    Ok(())
}

#[laravel::test]
async fn refuse_an_apple_podcasts_link_without_a_public_feed(app: Application) -> laravel::Result<()> {
    public_network(&app);
    let _http = client::fake()
        .with("itunes.apple.com/lookup*", json!({ "resultCount": 0, "results": [] }))
        .prevent_stray_requests();
    let user = User::factory().create().await?;

    for url in [
        "https://podcasts.apple.com/us/podcast/exclusive/id123",
        // No ID to look up.
        "https://itunes.apple.com/us/podcast/exclusive",
    ] {
        let error = podcast_service::add_podcast(url, &user).await.unwrap_err();
        assert_eq!(
            podcast_error(&error),
            &PodcastError::ApplePodcastsFeedNotFound { url: url.to_owned() }
        );
    }

    Ok(())
}

#[laravel::test]
async fn add_podcast_follows_feed_redirects(app: Application) -> laravel::Result<()> {
    public_network(&app);
    let _http = client::fake()
        .with(
            FEED_URL,
            client::response()
                .status(301)
                .header("Location", "https://example.org/real-feed.xml"),
        )
        .with("https://example.org/real-feed.xml", fixture("podcast.xml"))
        .prevent_stray_requests();

    let podcast = podcast_service::add_podcast(FEED_URL, &User::factory().create().await?).await?;

    assert_eq!(podcast.title, "Podcast Feed Parser");
    assert_eq!(episodes(&podcast).await?.len(), 8);

    Ok(())
}

#[laravel::test]
async fn subscribe_user_to_podcast(app: Application) -> laravel::Result<()> {
    public_network(&app);
    let _http = client::fake().prevent_stray_requests();
    let podcast = create!(Podcast::factory() {
        url: FEED_URL,
        title: "My Cool Podcast",
    })
    .await?;
    let user = User::factory().create().await?;
    assert!(!subscribed(&user, &podcast).await?);

    podcast_service::add_podcast(FEED_URL, &user).await?;

    assert!(subscribed(&user, &podcast).await?);
    // Synced just now, so it isn't refreshed.
    assert_eq!(Podcast::find(podcast.id).await?.unwrap().title, "My Cool Podcast");

    Ok(())
}

#[laravel::test]
async fn resubscribe_user_to_podcast_throws(app: Application) -> laravel::Result<()> {
    public_network(&app);
    let podcast = create!(Podcast::factory() { url: FEED_URL }).await?;
    let user = User::factory().create().await?;
    podcast_service::subscribe_user_to_podcast(&user, &podcast).await?;

    let error = podcast_service::add_podcast(FEED_URL, &user).await.unwrap_err();

    assert_eq!(
        podcast_error(&error),
        &PodcastError::AlreadySubscribed {
            user_id: user.id,
            podcast_id: podcast.id.to_string()
        }
    );
    assert_eq!(
        error.to_string(),
        format!("User {} has already subscribed to podcast {}", user.id, podcast.id)
    );

    Ok(())
}

/// HEAD answers with `Last-Modified` at `last_modified`; GET with `feed` (an empty 503 if none).
fn fake_feed_server(last_modified: Timestamp, feed: Option<String>) -> client::HttpFake {
    client::fake()
        .with(FEED_URL, move |request: &Request| {
            if *request.method() == Method::HEAD {
                client::response().header("Last-Modified", &rfc1123(last_modified))
            } else {
                match &feed {
                    Some(feed) => client::response().body(feed.clone()),
                    None => client::response().status(503),
                }
            }
        })
        .prevent_stray_requests()
}

#[laravel::test]
async fn adding_refreshes_obsolete_podcast(app: Application) -> laravel::Result<()> {
    public_network(&app);
    let _http = fake_feed_server(Timestamp::now(), Some(fixture("podcast.xml")));
    // Before the feed's lastBuildDate (2024), so the refresh isn't skipped.
    let podcast = create!(Podcast::factory() {
        url: FEED_URL,
        title: "Shall be changed very sad",
        last_synced_at: "2023-01-01T00:00:00".parse::<DateTime>().unwrap(),
    })
    .await?;
    let user = User::factory().create().await?;
    podcast_service::subscribe_user_to_podcast(&user, &podcast).await?;

    let error = podcast_service::add_podcast(FEED_URL, &user).await.unwrap_err();

    assert!(matches!(podcast_error(&error), PodcastError::AlreadySubscribed { .. }));
    let podcast = Podcast::find(podcast.id).await?.unwrap();
    assert_eq!(episodes(&podcast).await?.len(), 8);
    assert_eq!(podcast.title, "Podcast Feed Parser");
    assert!(podcast.last_synced_at > days_ago(1));

    Ok(())
}

#[laravel::test]
async fn subscribe_user_to_obsolete_podcast_whose_feed_is_unavailable(app: Application) -> laravel::Result<()> {
    public_network(&app);
    let _http = fake_feed_server(Timestamp::now(), None);
    let podcast = create!(Podcast::factory() {
        url: FEED_URL,
        title: "My Cool Podcast",
        last_synced_at: days_ago(3),
    })
    .await?;
    let user = User::factory().create().await?;

    podcast_service::add_podcast(FEED_URL, &user).await?;

    assert!(subscribed(&user, &podcast).await?);
    assert_eq!(Podcast::find(podcast.id).await?.unwrap().title, "My Cool Podcast");

    Ok(())
}

#[laravel::test]
async fn podcast_not_obsolete_if_synced_recently(app: Application) -> laravel::Result<()> {
    public_network(&app);
    let http = client::fake();
    let podcast = create!(Podcast::factory() {
        last_synced_at: now().checked_sub(6.hours()).unwrap(),
    })
    .await?;

    assert!(!podcast_service::is_podcast_obsolete(&podcast).await);
    http.assert_sent_count(0);

    Ok(())
}

#[laravel::test]
async fn podcast_obsolete_if_modified_since_last_sync(app: Application) -> laravel::Result<()> {
    public_network(&app);
    let _http = fake_feed_server(Timestamp::now(), None);
    let podcast = create!(Podcast::factory() {
        url: FEED_URL,
        last_synced_at: days_ago(1),
    })
    .await?;

    assert!(podcast_service::is_podcast_obsolete(&podcast).await);

    Ok(())
}

/// Note #428's first case: `Carbon::createFromFormat(Carbon::RFC1123, ..)` reads a real header's
/// `GMT`, and the podcast stays fresh when the feed wasn't modified after the last sync.
#[laravel::test]
async fn podcast_not_obsolete_if_not_modified_since_last_sync(app: Application) -> laravel::Result<()> {
    public_network(&app);
    let _http = client::fake().with(
        "example.com/*",
        client::response().header("Last-Modified", "Wed, 02 Dec 2020 10:00:00 GMT"),
    );
    let at = |time: &str| time.parse::<DateTime>().unwrap();
    let synced_after = create!(Podcast::factory() {
        url: FEED_URL,
        last_synced_at: at("2020-12-02T10:00:01"),
    })
    .await?;
    let synced_before = create!(Podcast::factory() {
        url: "https://example.com/other.xml",
        last_synced_at: at("2020-12-02T09:59:59"),
    })
    .await?;

    assert!(!podcast_service::is_podcast_obsolete(&synced_after).await);
    assert!(podcast_service::is_podcast_obsolete(&synced_before).await);

    Ok(())
}

#[laravel::test]
async fn podcast_obsolete_if_no_or_an_unreadable_last_modified_header(app: Application) -> laravel::Result<()> {
    public_network(&app);
    let podcast = create!(Podcast::factory() {
        url: FEED_URL,
        last_synced_at: days_ago(1),
    })
    .await?;

    for last_modified in [None, Some("yesterday"), Some("2026-12-02T10:00:00Z")] {
        let response = match last_modified {
            Some(value) => client::response().header("Last-Modified", value),
            None => client::response(),
        };
        let _http = client::fake().with(FEED_URL, response);

        assert!(podcast_service::is_podcast_obsolete(&podcast).await, "{last_modified:?}");
    }

    Ok(())
}

#[laravel::test]
async fn podcast_obsolete_forced_when_feed_url_is_unsafe(app: Application) -> laravel::Result<()> {
    public_network(&app);
    let http = client::fake();
    let podcast = create!(Podcast::factory() {
        url: "http://127.0.0.1/feed.xml",
        last_synced_at: days_ago(1),
    })
    .await?;

    assert!(podcast_service::is_podcast_obsolete(&podcast).await);
    http.assert_sent_count(0);

    Ok(())
}

#[laravel::test]
async fn podcast_obsolete_when_feed_head_redirects_to_private_host(app: Application) -> laravel::Result<()> {
    public_network(&app);
    let http = client::fake()
        .with(
            FEED_URL,
            client::response()
                .status(302)
                .header("Location", "http://127.0.0.1/feed.xml"),
        )
        .with("*", 200);
    let podcast = create!(Podcast::factory() {
        url: FEED_URL,
        last_synced_at: days_ago(1),
    })
    .await?;

    assert!(podcast_service::is_podcast_obsolete(&podcast).await);
    http.assert_not_sent(|request| request.url().contains("127.0.0.1"));

    Ok(())
}

#[laravel::test]
async fn update_episode_progress(_app: Application) -> laravel::Result<()> {
    let episode = Song::factory().as_episode().create().await?;
    let other = Song::factory().as_episode().create().await?;
    let podcast = episode.podcast().first().await?.unwrap();
    let user = User::factory().create().await?;
    podcast_service::subscribe_user_to_podcast(&user, &podcast).await?;

    podcast_service::update_episode_progress(&user, &episode, 123).await?;
    podcast_service::update_episode_progress(&user, &episode, 150).await?;

    let subscription = PodcastUser::query()
        .filter(PodcastUser::user_id.eq(user.id))
        .sole()
        .await?;
    assert_eq!(
        subscription.state.encode().as_deref(),
        Some(format!(r#"{{"current_episode":"{0}","progresses":{{"{0}":150}}}}"#, episode.id).as_str())
    );

    // Not subscribed to the other episode's podcast.
    assert!(podcast_service::update_episode_progress(&user, &other, 1).await.is_err());

    Ok(())
}

#[laravel::test]
async fn get_streamable_url(app: Application) {
    public_network(&app);
    let http = client::fake().with(
        "https://example.com/episode.mp3",
        client::response().header("Access-Control-Allow-Origin", "*"),
    );

    assert_eq!(
        podcast_service::get_streamable_url("https://example.com/episode.mp3").await.as_deref(),
        Some("https://example.com/episode.mp3")
    );
    http.assert_sent(|request| {
        *request.method() == Method::OPTIONS
            && request.header("Origin") == Some("*")
            && request.header("User-Agent").is_some_and(|agent| agent.contains("Chrome/146"))
    });
}

#[laravel::test]
async fn streamable_url_not_available(app: Application) {
    public_network(&app);
    let _http = client::fake().with("https://example.com/episode.mp3", 200);

    assert_eq!(podcast_service::get_streamable_url("https://example.com/episode.mp3").await, None);
}

#[laravel::test]
async fn get_streamable_url_falls_back_to_head_when_options_is_refused(app: Application) {
    public_network(&app);
    let http = client::fake().with("https://example.com/episode.mp3", |request: &Request| {
        if *request.method() == Method::OPTIONS {
            client::response().status(405)
        } else {
            client::response().header("Access-Control-Allow-Origin", "*")
        }
    });

    assert_eq!(
        podcast_service::get_streamable_url("https://example.com/episode.mp3").await.as_deref(),
        Some("https://example.com/episode.mp3")
    );
    http.assert_sent(|request| *request.method() == Method::HEAD);
}

#[laravel::test]
async fn get_streamable_url_follows_redirects(app: Application) {
    public_network(&app);
    let _http = client::fake()
        .with(
            "https://example.com/episode.mp3",
            client::response()
                .status(302)
                .header("Location", "https://redir.example.com/track"),
        )
        .with(
            "https://redir.example.com/track",
            client::response()
                .status(302)
                .header("Location", "https://assets.example.com/episode.mp3"),
        )
        .with(
            "https://assets.example.com/episode.mp3",
            client::response().header("Access-Control-Allow-Origin", "*"),
        )
        .prevent_stray_requests();

    assert_eq!(
        podcast_service::get_streamable_url("https://example.com/episode.mp3").await.as_deref(),
        Some("https://assets.example.com/episode.mp3")
    );
}

#[laravel::test]
async fn get_streamable_url_rejects_unsafe_urls(app: Application) {
    public_network(&app);
    let http = client::fake().with("*", client::response().header("Access-Control-Allow-Origin", "*"));

    for url in [
        "http://169.254.169.254/latest/meta-data/",
        "http://127.0.0.1:6379/INFO",
        "http://10.0.0.1/admin",
        "file:///etc/passwd",
    ] {
        assert_eq!(podcast_service::get_streamable_url(url).await, None, "{url}");
    }
    http.assert_sent_count(0);
}

#[laravel::test]
async fn get_streamable_url_rejects_redirect_to_private_host(app: Application) {
    public_network(&app);
    let http = client::fake()
        .with(
            "https://example.com/episode.mp3",
            client::response()
                .status(302)
                .header("Location", "http://127.0.0.1/episode.mp3"),
        )
        .with("*", client::response().header("Access-Control-Allow-Origin", "*"));

    assert_eq!(podcast_service::get_streamable_url("https://example.com/episode.mp3").await, None);
    http.assert_not_sent(|request| request.url().contains("127.0.0.1"));
}

#[laravel::test]
async fn add_podcast_skips_episodes_with_unsafe_enclosure_urls(app: Application) -> laravel::Result<()> {
    public_network(&app);
    let _http = client::fake().with(FEED_URL, fixture("podcast-with-unsafe-enclosures.xml"));

    let podcast = podcast_service::add_podcast(FEED_URL, &User::factory().create().await?).await?;

    let paths: Vec<String> = episodes(&podcast).await?.into_iter().map(|episode| episode.path).collect();
    assert_eq!(paths, ["https://example.com/episodes/safe.mp3"]);

    Ok(())
}

#[laravel::test]
async fn refresh_podcast_uses_last_build_date_when_pub_date_is_stale(app: Application) -> laravel::Result<()> {
    public_network(&app);
    // pubDate is 2021 and lastBuildDate 2024-05-02; the last sync falls between them.
    let _http = client::fake().with(FEED_URL, fixture("podcast-stale-pubdate.xml"));
    let podcast = create!(Podcast::factory() {
        url: FEED_URL,
        title: "Old Title",
        last_synced_at: "2023-01-01T00:00:00".parse::<DateTime>().unwrap(),
    })
    .await?;

    let refreshed = podcast_service::refresh_podcast(podcast).await?;

    assert_eq!(refreshed.title, "Podcast Feed Parser");
    assert_eq!(episodes(&refreshed).await?.len(), 8);

    Ok(())
}

#[laravel::test]
async fn refresh_podcast_skips_a_feed_not_updated_since_the_last_sync(app: Application) -> laravel::Result<()> {
    public_network(&app);
    let _http = client::fake().with(FEED_URL, fixture("podcast-stale-pubdate.xml"));
    let podcast = create!(Podcast::factory() {
        url: FEED_URL,
        title: "Old Title",
        last_synced_at: "2024-05-03T00:00:00".parse::<DateTime>().unwrap(),
    })
    .await?;

    let refreshed = podcast_service::refresh_podcast(podcast).await?;

    assert_eq!(refreshed.title, "Old Title");
    assert!(episodes(&refreshed).await?.is_empty());

    Ok(())
}

/// Note #428's third case: XML that breaks after the channel's dates fails the refresh and changes
/// nothing. PHP reads the dates (2021 and 2024) before the break, finds them after the last sync,
/// then fails reading the episodes; Rust fails reading the dates.
#[laravel::test]
async fn refreshing_a_feed_that_breaks_after_its_pub_date_fails(app: Application) -> laravel::Result<()> {
    public_network(&app);
    let feed = fixture("podcast-stale-pubdate.xml");
    let broken = &feed[..feed.find("<item>").unwrap() + "<item><title>Cut".len()];
    let _http = client::fake().with(FEED_URL, broken.to_owned());
    let podcast = create!(Podcast::factory() {
        url: FEED_URL,
        title: "Old Title",
        last_synced_at: "2023-01-01T00:00:00".parse::<DateTime>().unwrap(),
    })
    .await?;

    assert!(podcast_service::refresh_podcast(podcast.clone()).await.is_err());

    assert_eq!(Podcast::find(podcast.id.clone()).await?.unwrap().title, "Old Title");
    assert!(episodes(&podcast).await?.is_empty());

    Ok(())
}

#[laravel::test]
async fn add_podcast_stores_every_episode_of_a_feed_larger_than_one_insert_batch(app: Application) -> laravel::Result<()> {
    public_network(&app);
    let items: String = (1..=3000)
        .map(|number| {
            format!(
                "<item><title>Episode {number}</title><guid>episode-{number}</guid>\
                 <enclosure url=\"https://example.com/{number}.mp3\" length=\"1\" type=\"audio/mpeg\"/></item>"
            )
        })
        .collect();
    let feed = format!("<?xml version=\"1.0\"?><rss version=\"2.0\"><channel><title>Big</title>{items}</channel></rss>");
    let _http = client::fake().with(FEED_URL, feed);

    let podcast = podcast_service::add_podcast(FEED_URL, &User::factory().create().await?).await?;

    assert_eq!(episodes(&podcast).await?.len(), 3000);

    Ok(())
}

#[laravel::test]
async fn store_an_episode_once_when_its_feed_repeats_its_guid(app: Application) -> laravel::Result<()> {
    public_network(&app);
    let _http = client::fake().with(FEED_URL, feed_with_guids("Repeats", &["same", "same"]));

    let podcast = podcast_service::add_podcast(FEED_URL, &User::factory().create().await?).await?;

    assert_eq!(episodes(&podcast).await?.len(), 1);

    Ok(())
}

#[laravel::test]
async fn let_two_podcasts_use_the_same_episode_guids(app: Application) -> laravel::Result<()> {
    public_network(&app);
    let _http = client::fake()
        .with("https://example.com/first.xml", feed_with_guids("First", &["1", "2"]))
        .with("https://example.com/second.xml", feed_with_guids("Second", &["1", "2"]));

    podcast_service::add_podcast("https://example.com/first.xml", &User::factory().create().await?).await?;
    let second =
        podcast_service::add_podcast("https://example.com/second.xml", &User::factory().create().await?).await?;

    assert_eq!(episodes(&second).await?.len(), 2);

    Ok(())
}

#[laravel::test]
async fn add_podcast_checks_each_enclosure_host_once(app: Application) -> laravel::Result<()> {
    let resolver = public_network(&app);
    let _http = client::fake().with(FEED_URL, fixture("podcast.xml"));

    let podcast = podcast_service::add_podcast(FEED_URL, &User::factory().create().await?).await?;

    assert_eq!(episodes(&podcast).await?.len(), 8);
    // One lookup for fetching the feed, one for every episode's enclosure on http://example.com.
    assert_eq!(resolver.lookups.lock().unwrap().len(), 2);

    Ok(())
}

const SUBSCRIBER: &str = "podcast-subscriber@koel.test";

/// The feeds both backends subscribe to: koel's fixture and #90's Podcasting 2.0, edge-case and
/// Latin-1 feeds.
fn parity_feeds() -> Vec<(String, PathBuf)> {
    let feeds = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/podcast/feeds");

    vec![
        (FEED_URL.to_owned(), fixture_path("podcast.xml")),
        (
            "https://example.com/unsafe.xml".to_owned(),
            fixture_path("podcast-with-unsafe-enclosures.xml"),
        ),
        ("https://example.com/2.0.xml".to_owned(), feeds.join("podcasting-2.0.xml")),
        ("https://example.com/edge.xml".to_owned(), feeds.join("edge-cases.xml")),
        ("https://example.com/latin-1.xml".to_owned(), feeds.join("latin-1.xml")),
    ]
}

/// The issue's acceptance check: subscribing to the same feeds on PHP and on Rust leaves the same
/// podcasts, podcast_user and songs rows, except generated IDs and times.
#[laravel::test]
async fn php_and_rust_subscribe_to_the_same_rows(_app: Application) -> laravel::Result<()> {
    let Some(php) = SharedDatabase::create("koel_podcast_service_php") else {
        return Ok(());
    };
    let rust = SharedDatabase::create("koel_podcast_service_rust").expect("PHP is present");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/podcast_service/legacy.php");
    let feeds = parity_feeds();

    for side in [&php, &rust] {
        side.app()
            .scope(async || create!(User::factory() { email: SUBSCRIBER }).await)
            .await?;
    }

    let mut args = vec!["subscribe".to_owned(), SUBSCRIBER.to_owned()];
    args.extend(feeds.iter().map(|(url, file)| format!("{url}={}", file.display())));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    php.php(&script, &args, "");

    let rust_app = rust.app();
    rust_app.swap(Network::with_resolver(PublicNetwork::default()));
    rust_app
        .scope(async || {
            let mut http = client::fake().prevent_stray_requests();
            for (url, file) in &feeds {
                http = http.with(url.as_str(), client::response().body(std::fs::read(file)?));
            }
            let user = User::query().filter(User::email.eq(SUBSCRIBER)).first_or_fail().await?;
            for (url, _) in &feeds {
                podcast_service::add_podcast(url, &user).await?;
            }
            drop(http);
            Ok::<(), laravel::Error>(())
        })
        .await?;

    let expected: Value = serde_json::from_str(&php.php(&script, &["dump"], ""))?;
    let actual: Value = serde_json::from_str(&rust.php(&script, &["dump"], ""))?;

    let added = expected["podcasts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|podcast| podcast["added_by"] == SUBSCRIBER)
        .count();
    assert_eq!(added, feeds.len());
    assert!(expected["songs"].as_array().unwrap().len() > 10);
    assert_eq!(actual, expected);

    Ok(())
}
