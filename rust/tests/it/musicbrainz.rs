//! Ports of tests/Unit/Services/Integrations/MusicBrainzRateLimiterTest.php and
//! tests/Unit/Http/Integrations/MusicBrainz/MusicBrainzConnectorTest.php. The limiter sleeps
//! through a fake that moves the application's frozen clock, as PHP's
//! `Sleep::fake(syncWithCarbon: true)` does, so nothing really waits.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use app::http::integrations::musicbrainz::MusicBrainzConnector;
use app::services::integrations::musicbrainz_rate_limiter::{MusicBrainzBusy, MusicBrainzRateLimiter, Sleep};
use app::testing::{http_fixture, sent_path, sent_query};
use laravel::db;
use laravel::http::client;
use laravel::testing::prelude::*;
use serde_json::json;

/// A limiter on `queue_connection` whose waits move `app`'s clock, and the waits it made.
fn limiter(app: &Application, queue_connection: &str) -> (MusicBrainzRateLimiter, Arc<Mutex<Vec<Duration>>>) {
    app.freeze_time();
    let slept = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&slept);
    let clock = app.clone();
    let sleep: Sleep = Arc::new(move |duration| {
        record.lock().unwrap().push(duration);
        clock.travel(duration);
        Box::pin(async {})
    });

    (MusicBrainzRateLimiter::new(queue_connection).sleep_with(sleep), slept)
}

fn slept(waits: &Arc<Mutex<Vec<Duration>>>) -> Vec<Duration> {
    waits.lock().unwrap().clone()
}

fn assert_busy(result: laravel::Result<impl std::fmt::Debug>) {
    let error = result.expect_err("a slot was free");
    assert!(error.is::<MusicBrainzBusy>(), "not busy: {error}");
}

#[laravel::test]
async fn give_the_first_request_a_slot_right_away(app: Application) -> laravel::Result<()> {
    let (limiter, waits) = limiter(&app, "sync");

    limiter.take_request_slot().await?;

    assert!(slept(&waits).is_empty());
    Ok(())
}

#[laravel::test]
async fn make_the_next_request_wait_a_second_when_allowed_to_wait(app: Application) -> laravel::Result<()> {
    let (limiter, waits) = limiter(&app, "redis");
    limiter.take_request_slot().await?;

    limiter
        .wait_for_request_slots_up_to(Duration::from_secs(5), limiter.take_request_slot())
        .await?;

    assert_eq!(slept(&waits), [Duration::from_secs(1)]);
    Ok(())
}

#[laravel::test]
async fn refuse_the_next_request_when_it_cannot_wait(app: Application) -> laravel::Result<()> {
    let (limiter, waits) = limiter(&app, "redis");
    limiter.take_request_slot().await?;

    assert_busy(limiter.take_request_slot().await);
    assert!(slept(&waits).is_empty());
    Ok(())
}

#[laravel::test]
async fn share_the_slot_between_limiter_instances(app: Application) -> laravel::Result<()> {
    limiter(&app, "redis").0.take_request_slot().await?;

    assert_busy(limiter(&app, "redis").0.take_request_slot().await);
    Ok(())
}

#[laravel::test]
async fn wait_a_few_seconds_inside_the_request_without_a_queue(app: Application) -> laravel::Result<()> {
    let (limiter, waits) = limiter(&app, "sync");
    limiter.take_request_slot().await?;

    limiter.take_request_slot().await?;

    assert_eq!(slept(&waits), [Duration::from_secs(1)]);
    Ok(())
}

#[laravel::test]
async fn hold_every_request_back_after_musicbrainz_refuses_one(app: Application) -> laravel::Result<()> {
    let (limiter, waits) = limiter(&app, "sync");
    limiter.back_off().await?;

    // 30 seconds away, past the 3 seconds a request without a queue waits.
    assert_busy(limiter.take_request_slot().await);
    assert!(slept(&waits).is_empty());

    app.travel(30.seconds());
    limiter.take_request_slot().await?;
    Ok(())
}

#[laravel::test]
async fn queue_lookups_only_with_a_queue(_app: Application) {
    assert!(MusicBrainzRateLimiter::new("redis").can_queue_lookups());
    assert!(!MusicBrainzRateLimiter::new("sync").can_queue_lookups());
}

fn on_redis_queue() -> Application {
    app::testing::configure().with_env("QUEUE_CONNECTION", "redis").create()
}

fn on_sync_queue() -> Application {
    app::testing::configure().with_env("QUEUE_CONNECTION", "sync").create()
}

/// The container's limiter follows `QUEUE_CONNECTION`, as PHP's `#[Config('queue.default')]`.
#[laravel::test(app = on_redis_queue)]
async fn the_applications_limiter_queues_lookups_with_a_queue(_app: Application) -> laravel::Result<()> {
    assert!(laravel::resolve::<MusicBrainzRateLimiter>().await?.can_queue_lookups());
    Ok(())
}

#[laravel::test(app = on_sync_queue)]
async fn the_applications_limiter_waits_inline_without_a_queue(_app: Application) -> laravel::Result<()> {
    assert!(!laravel::resolve::<MusicBrainzRateLimiter>().await?.can_queue_lookups());
    Ok(())
}

#[laravel::test]
async fn never_shorten_a_back_off_already_under_way(app: Application) -> laravel::Result<()> {
    let (limiter, _) = limiter(&app, "redis");
    limiter.back_off().await?;

    app.travel((-20).seconds());
    limiter.back_off().await?;
    app.travel(35.seconds());

    assert_busy(limiter.take_request_slot().await);
    Ok(())
}

#[laravel::test]
async fn share_one_waiting_budget_across_every_request_inside(app: Application) -> laravel::Result<()> {
    let (limiter, waits) = limiter(&app, "redis");

    let result = limiter
        .wait_for_request_slots_up_to(Duration::from_millis(1500), async {
            limiter.take_request_slot().await?;
            limiter.take_request_slot().await?;
            limiter.take_request_slot().await
        })
        .await;

    assert_busy(result);
    assert_eq!(slept(&waits), [Duration::from_secs(1)]);
    Ok(())
}

/// The deadline belongs to the requests inside the callback: one after it doesn't wait.
#[laravel::test]
async fn stop_waiting_once_the_callback_returns(app: Application) -> laravel::Result<()> {
    let (limiter, _) = limiter(&app, "redis");
    limiter
        .wait_for_request_slots_up_to(Duration::from_secs(5), limiter.take_request_slot())
        .await?;

    assert_busy(limiter.take_request_slot().await);
    Ok(())
}

#[laravel::test]
async fn make_the_second_of_two_concurrent_callers_wait_for_the_next_slot(app: Application) -> laravel::Result<()> {
    let (limiter, waits) = limiter(&app, "sync");
    let started = laravel::now().timestamp().as_microsecond();

    let (first, second) = tokio::join!(limiter.take_request_slot(), limiter.take_request_slot());

    first?;
    second?;
    assert_eq!(slept(&waits), [Duration::from_secs(1)]);
    let next_slot_at = db::query!("SELECT next_slot_at FROM musicbrainz_rate_limit WHERE id = 1")
        .scalar::<i64>()
        .await?;
    assert_eq!(next_slot_at, Some(started + 2_000_000));
    Ok(())
}

#[laravel::test]
async fn take_a_slot_before_every_request(app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("musicbrainz.org/*", client::response().json(json!({ "artists": [] })))
        .prevent_stray_requests();
    let (limiter, _) = limiter(&app, "redis");
    let musicbrainz = MusicBrainzConnector::new(limiter.clone());

    musicbrainz.send(musicbrainz.search_for_artist("Skid Row")).await?;

    http.assert_sent_count(1);
    assert_busy(limiter.take_request_slot().await);
    Ok(())
}

#[laravel::test]
async fn send_nothing_when_no_slot_is_free(app: Application) -> laravel::Result<()> {
    let http = client::fake().with("musicbrainz.org/*", client::response().json(json!({ "artists": [] })));
    let (limiter, _) = limiter(&app, "redis");
    limiter.take_request_slot().await?;
    let musicbrainz = MusicBrainzConnector::new(limiter);

    assert_busy(musicbrainz.send(musicbrainz.search_for_artist("Skid Row")).await);

    http.assert_sent_count(0);
    Ok(())
}

#[laravel::test]
async fn back_off_when_musicbrainz_refuses_the_request(app: Application) -> laravel::Result<()> {
    // (status, whether the send fails, whether every process then backs off)
    for (status, fails, backs_off) in [
        (503, true, true),
        (429, true, true),
        (500, true, false),
        (404, false, false),
    ] {
        let _http = client::fake().with("musicbrainz.org/*", client::response().status(status));
        let (limiter, _) = limiter(&app, "redis");
        let musicbrainz = MusicBrainzConnector::new(limiter.clone());

        let result = musicbrainz.send(musicbrainz.search_for_artist("Skid Row")).await;

        match &result {
            Err(error) => assert!(
                fails && matches!(error.downcast_ref(), Some(client::Error::Status(_))),
                "{status}: {error}"
            ),
            Ok(_) => assert!(!fails, "{status} didn't fail"),
        }
        app.travel(2.seconds());
        let slot = limiter.take_request_slot().await;
        assert_eq!(slot.is_err(), backs_off, "{status}: {slot:?}");
        app.travel(31.seconds());
    }
    Ok(())
}

#[laravel::test]
async fn the_requests_send_phps_paths_and_queries(app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("musicbrainz.org/*", http_fixture("musicbrainz/artist-search.json"))
        .prevent_stray_requests();
    let (limiter, _) = limiter(&app, "redis");
    let musicbrainz = MusicBrainzConnector::new(limiter);
    let mbid = "5b11f4ce-a62d-471e-81fc-a69a8278c7da";
    let base = "https://musicbrainz.org/ws/2";
    let cases = [
        (
            musicbrainz.get_artist_url_relationships(mbid),
            format!("{base}/artist/{mbid}"),
            vec![("inc", "url-rels")],
        ),
        (
            musicbrainz.get_recordings(mbid),
            format!("{base}/release/{mbid}"),
            vec![("inc", "recordings")],
        ),
        (
            musicbrainz.get_release_group_for_release(mbid),
            format!("{base}/release/{mbid}"),
            vec![("inc", "release-groups")],
        ),
        (
            musicbrainz.get_release_group_url_relationships(mbid),
            format!("{base}/release-group/{mbid}"),
            vec![("inc", "url-rels")],
        ),
        (
            musicbrainz.search_for_artist(r#"The "Band" \o/"#),
            format!("{base}/artist"),
            vec![("query", r#"artist:"The \"Band\" \\o/""#), ("limit", "1")],
        ),
        (
            musicbrainz.search_for_release("Ágætis byrjun", "Sigur Rós"),
            format!("{base}/release"),
            vec![
                ("query", r#"release:"Ágætis byrjun" AND artist:"Sigur Rós""#),
                ("limit", "1"),
            ],
        ),
    ];

    for (request, path, query) in cases {
        app.travel(1.seconds());
        musicbrainz.send(request).await?;

        let query = query
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect();
        http.assert_sent(|request| {
            sent_path(request) == path
                && sent_query(request) == query
                && request.has_header("accept", "application/json")
        });
    }
    http.assert_sent_count(6);
    Ok(())
}
