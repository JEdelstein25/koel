//! Port of tests/Feature/Commands/SyncPodcastsCommandTest.php, with SyncPodcastsChunkCommandTest's
//! cases on the parallel path that replaces the chunk command (#94), against faked feeds and a
//! resolver that answers every host with a public address.

use std::net::IpAddr;
use std::path::Path;

use app::models::{Podcast, Song, now};
use app::services::network::{Lookup, Network, Resolver};
use laravel::http::Method;
use laravel::http::client::{self, Request};
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use laravel::time::civil::DateTime;

struct PublicNetwork;

impl Resolver for PublicNetwork {
    fn lookup<'a>(&'a self, _host: &'a str) -> Lookup<'a> {
        Box::pin(async { Ok(vec!["93.184.215.14".parse::<IpAddr>().unwrap()]) })
    }
}

fn feed() -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/podcast.xml")).unwrap()
}

/// Feeds at `https://feeds.test/<name>.xml`: HEAD answers with a fresh Last-Modified, GET with
/// koel's podcast fixture, except `broken.xml`, whose GET fails.
fn fake_feeds(app: &Application) -> client::HttpFake {
    app.swap(Network::with_resolver(PublicNetwork));
    let last_modified = laravel::time::Timestamp::now()
        .strftime("%a, %d %b %Y %H:%M:%S GMT")
        .to_string();

    client::fake()
        .with("feeds.test/*", move |request: &Request| {
            if *request.method() == Method::HEAD {
                client::response().header("Last-Modified", &last_modified)
            } else if request.url().ends_with("/broken.xml") {
                client::response().status(503)
            } else {
                client::response().body(feed())
            }
        })
        .prevent_stray_requests()
}

/// Synced before the fixture's lastBuildDate (2024), so a refresh isn't skipped.
async fn stale(name: &str) -> laravel::Result<Podcast> {
    create!(Podcast::factory() {
        url: format!("https://feeds.test/{name}.xml"),
        title: name,
        last_synced_at: "2023-01-01T00:00:00".parse::<DateTime>().unwrap(),
    })
    .await
}

/// Synced an hour ago, so it isn't obsolete and nothing is fetched.
async fn fresh(name: &str) -> laravel::Result<Podcast> {
    create!(Podcast::factory() {
        url: format!("https://feeds.test/{name}.xml"),
        title: name,
        last_synced_at: now().checked_sub(1.hour()).unwrap(),
    })
    .await
}

async fn episode_count(podcast: &Podcast) -> laravel::Result<u64> {
    Song::query()
        .filter(Song::podcast_id.eq(podcast.id.clone()))
        .count()
        .await
}

async fn title(podcast: &Podcast) -> laravel::Result<String> {
    Ok(Podcast::find(podcast.id.clone()).await?.unwrap().title)
}

#[laravel::test]
async fn sync_podcasts(app: Application) -> laravel::Result<()> {
    let http = fake_feeds(&app);
    let (one, two) = (stale("one").await?, stale("two").await?);

    app.command("koel:podcasts:sync --jobs=1")
        .await
        .assert_successful()
        .assert_error_output_contains("Checking \"one\" for new content…")
        .assert_error_output_contains("Checking \"two\" for new content…")
        .assert_error_output_contains("└── Synchronizing episodes…");

    for podcast in [&one, &two] {
        assert_eq!(title(podcast).await?, "Podcast Feed Parser");
        assert_eq!(episode_count(podcast).await?, 8);
    }
    http.assert_sent_count(4);

    Ok(())
}

#[laravel::test]
async fn skip_non_obsolete_podcasts(app: Application) -> laravel::Result<()> {
    let http = fake_feeds(&app);
    let podcast = fresh("fresh").await?;

    app.command("koel:podcasts:sync --jobs=1")
        .await
        .assert_successful()
        .assert_error_output_contains("└── The podcast feed has not been updated recently, skipping.")
        .assert_error_output_missing("Synchronizing");

    assert_eq!(title(&podcast).await?, "fresh");
    http.assert_sent_count(0);

    Ok(())
}

#[laravel::test]
async fn handle_errors_gracefully(app: Application) -> laravel::Result<()> {
    let _http = fake_feeds(&app);
    let broken = stale("broken").await?;
    let working = stale("working").await?;

    app.command("koel:podcasts:sync --jobs=1").await.assert_successful();

    assert_eq!(title(&broken).await?, "broken");
    assert_eq!(episode_count(&working).await?, 8, "a failure doesn't stop the sync");

    Ok(())
}

#[laravel::test]
async fn handle_empty_library(app: Application) {
    app.command("koel:podcasts:sync")
        .await
        .assert_successful()
        .assert_error_output_contains("No podcasts to sync.");
}

fn podcasts_disabled() -> Application {
    app::testing::configure().with_env("PODCASTS_ENABLED", "false").create()
}

#[laravel::test(app = podcasts_disabled)]
async fn do_nothing_when_podcasts_are_disabled(app: Application) -> laravel::Result<()> {
    let http = fake_feeds(&app);
    let podcast = stale("stale").await?;

    app.command("koel:podcasts:sync")
        .await
        .assert_successful()
        .assert_error_output_contains("Podcasts are disabled.");

    assert_eq!(title(&podcast).await?, "stale");
    http.assert_sent_count(0);

    Ok(())
}

/// The issue's acceptance: of a fresh and a stale podcast, only the stale one syncs.
#[laravel::test]
async fn sync_only_stale_podcasts_in_parallel(app: Application) -> laravel::Result<()> {
    let _http = fake_feeds(&app);
    let fresh = fresh("fresh").await?;
    let stale = stale("stale").await?;

    app.command("koel:podcasts:sync --jobs=2")
        .await
        .assert_successful()
        .assert_error_output_contains("Syncing 2 podcast(s) with 2 parallel workers.")
        .assert_error_output_contains("Skipped \"fresh\" (feed not updated recently)")
        // The title the feed gave it, as PHP reports it.
        .assert_error_output_contains("Synced \"Podcast Feed Parser\"");

    assert_eq!(title(&fresh).await?, "fresh");
    assert_eq!(episode_count(&fresh).await?, 0);
    assert_eq!(title(&stale).await?, "Podcast Feed Parser");
    assert_eq!(episode_count(&stale).await?, 8);

    Ok(())
}

#[laravel::test]
async fn report_errors_in_parallel_and_keep_going(app: Application) -> laravel::Result<()> {
    let _http = fake_feeds(&app);
    let _broken = stale("broken").await?;
    let others = [stale("a").await?, stale("b").await?];

    // Three podcasts in chunks of two and one; jobs above the count fall back to the count.
    app.command("koel:podcasts:sync --jobs=2")
        .await
        .assert_successful()
        .assert_error_output_contains("Syncing 3 podcast(s) with 2 parallel workers.")
        .assert_error_output_contains("Error syncing \"broken\": ")
        .assert_error_output_contains("Synced \"Podcast Feed Parser\"");

    for podcast in &others {
        assert_eq!(episode_count(podcast).await?, 8, "both chunks ran");
    }

    app.command("koel:podcasts:sync -J 9")
        .await
        .assert_successful()
        .assert_error_output_contains("Syncing 3 podcast(s) with 3 parallel workers.");

    Ok(())
}

#[laravel::test]
async fn sync_with_four_jobs_by_default(app: Application) -> laravel::Result<()> {
    let _http = fake_feeds(&app);
    for name in ["a", "b", "c", "d", "e"] {
        fresh(name).await?;
    }

    app.command("koel:podcasts:sync")
        .await
        .assert_successful()
        .assert_error_output_contains("Syncing 5 podcast(s) with 4 parallel workers.")
        .assert_error_output_contains("Skipped \"e\"");

    Ok(())
}
