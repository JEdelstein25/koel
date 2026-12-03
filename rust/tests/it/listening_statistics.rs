//! Ports of tests/Feature/ListeningStatisticsTest.php,
//! tests/Integration/Services/ListeningStatisticsServiceTest.php and
//! tests/Unit/Services/ListeningStreakCalculatorTest.php, plus the request's odd inputs.

use app::enums::{Edition, ListeningPeriod};
use app::helpers::image_storage_url;
use app::helpers::timezone_identifiers::TIMEZONE_IDENTIFIERS;
use app::models::{Album, Artist, Play, Song, User};
use app::queries::Viewer;
use app::services::listening_streak_calculator::{ListeningStreak, calculate_streak};
use app::services::{interaction_service, listening_statistics_service, token_manager};
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use laravel::time::civil::DateTime;
use laravel::time::tz::TimeZone;
use laravel::time::ToSpan;
use serde_json::json;

/// `Carbon::setTestNow('2026-10-09 15:30:00')`.
fn freeze(app: &Application) {
    app.travel_to("2026-10-09T15:30:00Z".parse::<Timestamp>().unwrap());
}

fn now() -> DateTime {
    app::models::now()
}

fn days_ago(days: i64) -> DateTime {
    now().checked_sub(days.days()).unwrap()
}

fn at(time: &str) -> DateTime {
    time.parse().unwrap()
}

async fn play(user: &User, song: &Song, played_at: DateTime) -> laravel::Result<()> {
    create!(Play::factory() { user_id: user.id, song_id: &song.id, played_at: played_at }).await?;
    Ok(())
}

/// A play of a new song.
async fn play_any(user: &User, played_at: DateTime) -> laravel::Result<()> {
    play(user, &Song::factory().create().await?, played_at).await
}

async fn statistics(app: &Application, query: &str, user: &User) -> laravel::Result<TestResponse> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;
    Ok(app
        .get(format!("/api/me/listening-statistics?{query}"))
        .header("accept", "application/json")
        .token(token)
        .await)
}

#[laravel::test]
async fn count_only_plays_in_the_period(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { length: 200.0 }).await?;
    play(&user, &song, days_ago(2)).await?;
    play(&user, &song, days_ago(2)).await?;
    play(&user, &song, days_ago(20)).await?;

    let response = statistics(&app, "period=week", &user).await?;
    response
        .assert_ok()
        .assert_json_path("summary.plays", 2)
        .assert_json_path("summary.listening_time", 400)
        .assert_json_path("summary.song_count", 1)
        .assert_json_path("summary.artist_count", 1);
    let body = response.json();
    for key in [
        "top_songs",
        "top_artists",
        "top_albums",
        "top_genres",
        "hourly_listening",
        "previous_summary",
        "discoveries",
    ] {
        assert!(body.get(key).is_some(), "{key} is missing");
    }
    // Two days ago: yesterday had no play, so the run is over.
    response
        .assert_json_path("streak.current_days", 0)
        .assert_json_path("streak.longest_days", 1);

    statistics(&app, "period=month", &user).await?.assert_json_path("summary.plays", 3);

    Ok(())
}

#[laravel::test]
async fn leave_out_other_users_plays(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    play_any(&user, now()).await?;
    for _ in 0..3 {
        Play::factory().create().await?;
    }

    statistics(&app, "period=all", &user).await?.assert_json_path("summary.plays", 1);

    Ok(())
}

#[laravel::test]
async fn rank_the_most_played_songs_first(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let favorite = Song::factory().create().await?;
    let other = Song::factory().create().await?;
    play(&user, &other, now()).await?;
    for _ in 0..3 {
        play(&user, &favorite, now()).await?;
    }

    statistics(&app, "period=all", &user)
        .await?
        .assert_json_path("top_songs.0.song.id", favorite.id.as_str())
        .assert_json_path("top_songs.0.song.type", "songs")
        .assert_json_path("top_songs.0.plays", 3)
        .assert_json_path("top_songs.1.song.id", other.id.as_str())
        .assert_json_path("top_songs.1.plays", 1);

    Ok(())
}

#[laravel::test]
async fn count_plays_and_listening_time_per_utc_hour(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { length: 100.0 }).await?;
    for time in ["2026-10-09T14:05:00", "2026-10-09T14:55:00", "2026-10-09T15:10:00"] {
        play(&user, &song, at(time)).await?;
    }

    statistics(&app, "period=week", &user).await?.assert_json_path(
        "hourly_listening",
        json!([
            { "hour": "2026-10-09T14:00:00Z", "plays": 2, "listening_time": 200 },
            { "hour": "2026-10-09T15:00:00Z", "plays": 1, "listening_time": 100 },
        ]),
    );

    Ok(())
}

#[laravel::test]
async fn reject_an_unknown_period(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    statistics(&app, "period=decade", &user)
        .await?
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The selected period is invalid.",
            "errors": { "period": ["The selected period is invalid."] },
        }));

    Ok(())
}

#[laravel::test]
async fn compare_with_the_previous_period(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { length: 180.0 }).await?;
    play_any(&user, days_ago(2)).await?;
    play(&user, &song, days_ago(10)).await?;
    play_any(&user, days_ago(20)).await?;

    statistics(&app, "period=week", &user)
        .await?
        .assert_json_path("previous_summary.plays", 1)
        .assert_json_path("previous_summary.listening_time", 180)
        .assert_json_path("previous_summary.song_count", 1);

    Ok(())
}

#[laravel::test]
async fn count_songs_and_artists_heard_for_the_first_time(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let user = User::factory().create().await?;
    let familiar = Song::factory().create().await?;
    let new_song = create!(Song::factory() { artist: Artist::factory() }).await?;
    play(&user, &familiar, days_ago(20)).await?;
    play(&user, &familiar, days_ago(2)).await?;
    play(&user, &new_song, days_ago(1)).await?;

    statistics(&app, "period=week", &user)
        .await?
        .assert_json_path("discoveries.song_count", 1)
        .assert_json_path("discoveries.artist_count", 1);

    Ok(())
}

#[laravel::test]
async fn leave_out_comparisons_for_all_time(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    play_any(&user, now()).await?;

    statistics(&app, "period=all", &user)
        .await?
        .assert_json_path("previous_summary", json!(null))
        .assert_json_path("discoveries", json!(null));

    Ok(())
}

#[laravel::test]
async fn count_the_streak_in_the_given_timezone(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let user = User::factory().create().await?;
    play_any(&user, at("2026-10-08T23:30:00")).await?;
    play_any(&user, at("2026-10-09T10:00:00")).await?;

    // Both are October 9 in Tokyo; in UTC they are two days.
    statistics(&app, "period=week&timezone=Asia/Tokyo", &user)
        .await?
        .assert_json_path("streak.longest_days", 1);
    statistics(&app, "period=week", &user)
        .await?
        .assert_json_path("streak.longest_days", 2);

    Ok(())
}

#[laravel::test]
async fn count_the_streak_from_plays_before_the_period(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let user = User::factory().create().await?;
    for days in [20, 19, 18, 1] {
        play_any(&user, days_ago(days)).await?;
    }

    statistics(&app, "period=week", &user)
        .await?
        .assert_json_path("streak.longest_days", 3)
        .assert_json_path("streak.current_days", 1);

    Ok(())
}

#[laravel::test]
async fn count_the_all_time_streak(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let user = User::factory().create().await?;
    for days in [30, 29, 28, 27, 2, 1, 0] {
        play_any(&user, days_ago(days)).await?;
    }

    statistics(&app, "period=all", &user)
        .await?
        .assert_json_path("streak.longest_days", 4)
        .assert_json_path("streak.current_days", 3);

    Ok(())
}

#[laravel::test]
async fn rank_artists_by_listening_time(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let user = User::factory().create().await?;
    let long_song = create!(Song::factory() { artist: Artist::factory(), length: 600.0 }).await?;
    let short_song = create!(Song::factory() { artist: Artist::factory(), length: 60.0 }).await?;
    for _ in 0..3 {
        play(&user, &short_song, days_ago(1)).await?;
    }
    play(&user, &long_song, days_ago(1)).await?;

    statistics(&app, "period=week", &user)
        .await?
        .assert_json_path("top_artists.0.artist.id", long_song.artist_id.as_ref().unwrap().as_str())
        .assert_json_path("top_artists.0.artist.type", "artists")
        .assert_json_path("top_artists.0.listening_time", 600)
        .assert_json_path("top_artists.1.artist.id", short_song.artist_id.as_ref().unwrap().as_str())
        .assert_json_path("top_artists.1.listening_time", 180);

    Ok(())
}

#[laravel::test]
async fn rank_albums_by_listening_time(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let user = User::factory().create().await?;
    let long_song = create!(Song::factory() { length: 500.0 }).await?;
    let short_song = create!(Song::factory() { length: 50.0 }).await?;
    play(&user, &short_song, days_ago(1)).await?;
    play(&user, &long_song, days_ago(1)).await?;

    let long_album = Album::find(long_song.album_id.clone().unwrap()).await?.unwrap();
    statistics(&app, "period=week", &user)
        .await?
        .assert_json_path("top_albums.0.album.id", long_album.id.as_str())
        .assert_json_path("top_albums.0.album.name", long_album.name())
        .assert_json_path("top_albums.0.listening_time", 500)
        .assert_json_path("top_albums.1.album.id", short_song.album_id.as_ref().unwrap().as_str());

    Ok(())
}

#[laravel::test]
async fn rank_genres_by_listening_time(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { length: 300.0 }).await?;
    song.sync_genres("Power Metal").await?;
    play(&user, &song, days_ago(1)).await?;
    play(&user, &song, days_ago(1)).await?;

    statistics(&app, "period=week", &user)
        .await?
        .assert_json_path("top_genres.0.name", "Power Metal")
        .assert_json_path("top_genres.0.listening_time", 600);

    Ok(())
}

#[laravel::test]
async fn give_artists_without_a_photo_their_most_listened_album_cover(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { image: "" }).await?;
    let favorite_album = create!(Album::factory() { artist: &artist, cover: "favorite.webp" }).await?;
    let other_album = create!(Album::factory() { artist: &artist, cover: "other.webp" }).await?;
    let favorite = create!(Song::factory() { artist: &artist, album: &favorite_album, length: 300.0 }).await?;
    let other = create!(Song::factory() { artist: &artist, album: &other_album, length: 100.0 }).await?;
    play(&user, &favorite, days_ago(1)).await?;
    play(&user, &other, days_ago(1)).await?;

    statistics(&app, "period=week", &user).await?.assert_json_path(
        "top_artists.0.album_cover",
        image_storage_url(Some("favorite.webp")).unwrap(),
    );

    Ok(())
}

#[laravel::test]
async fn match_php_on_odd_input(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let required = json!({
        "message": "The period field is required.",
        "errors": { "period": ["The period field is required."] },
    });
    let invalid_period = json!({
        "message": "The selected period is invalid.",
        "errors": { "period": ["The selected period is invalid."] },
    });
    let invalid_zone = json!({
        "message": "The timezone must be a valid zone.",
        "errors": { "timezone": ["The timezone must be a valid zone."] },
    });

    for (query, body) in [
        ("", &required),
        ("period=", &required),
        ("period=%20%20&timezone=UTC", &required),
        ("period[]=week", &invalid_period),
        ("period[a]=week", &invalid_period),
        ("period=WEEK", &invalid_period),
        ("period=week&timezone=utc", &invalid_zone),
        ("period=week&timezone[]=UTC", &invalid_zone),
        ("period=week&timezone=US/Pacific", &invalid_zone),
        ("period=week&timezone=Etc/GMT%2B5", &invalid_zone),
        ("period=week&timezone=all", &invalid_zone),
    ] {
        let response = statistics(&app, query, &user).await?;
        assert_eq!(response.status().as_u16(), 422, "{query}");
        response.assert_exact_json(body.clone());
    }

    statistics(&app, "period=decade&timezone=Mars/Base", &user)
        .await?
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The selected period is invalid. (and 1 more error)",
            "errors": {
                "period": ["The selected period is invalid."],
                "timezone": ["The timezone must be a valid zone."],
            },
        }));

    // TrimStrings, and the last of repeated keys.
    for query in [
        "period=%20week%20",
        "period=week&timezone=%20Asia/Tokyo%20",
        "period=decade&period=week",
        "period=all&timezone=Mars/Base&timezone=UTC",
    ] {
        let response = statistics(&app, query, &user).await?;
        assert_eq!(response.status().as_u16(), 200, "{query}");
    }

    // A blank zone passes `nullable`, then Carbon refuses it.
    for query in ["period=week&timezone=", "period=all&timezone=%20"] {
        let response = statistics(&app, query, &user).await?;
        assert_eq!(response.status().as_u16(), 500, "{query}");
    }

    Ok(())
}

#[laravel::test]
async fn refuse_an_unauthenticated_request(app: Application) -> laravel::Result<()> {
    app.get("/api/me/listening-statistics?period=week")
        .header("accept", "application/json")
        .await
        .assert_status(401);

    Ok(())
}

#[test]
fn every_zone_php_accepts_resolves() {
    for name in TIMEZONE_IDENTIFIERS {
        assert!(TimeZone::get(name).is_ok(), "{name} doesn't resolve");
    }
}

#[test]
fn listening_periods_count_back_as_carbon_does() {
    let now = at("2028-02-29T10:00:00");

    assert_eq!(ListeningPeriod::Week.starts_at(now), Some(at("2028-02-22T10:00:00")));
    assert_eq!(ListeningPeriod::Month.previous_starts_at(now), Some(at("2027-12-31T10:00:00")));
    // Carbon's `subYear` overflows into March.
    assert_eq!(ListeningPeriod::Year.starts_at(now), Some(at("2027-03-01T10:00:00")));
    assert_eq!(ListeningPeriod::Year.previous_starts_at(now), Some(at("2026-03-01T10:00:00")));
    assert_eq!(ListeningPeriod::AllTime.starts_at(now), None);
    assert_eq!(ListeningPeriod::from_value("all"), Some(ListeningPeriod::AllTime));
    assert_eq!(ListeningPeriod::from_value("All"), None);
}

// tests/Integration/Services/ListeningStatisticsServiceTest.php. PHP caches the totals until the
// user plays through InteractionService or the library changes; Rust computes them on every call
// until cutover (PHP still writes plays and the library without Rust's markers), so a play
// recorded any other way counts at once.
#[laravel::test]
async fn statistics_count_every_play_until_cutover(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = Song::factory().create().await?;
    let viewer = Viewer::new(&user, Edition::Community).await?;
    let plays = async || -> laravel::Result<i64> {
        Ok(listening_statistics_service::get_statistics(&viewer, ListeningPeriod::AllTime, &TimeZone::UTC)
            .await?
            .summary
            .plays)
    };

    play(&user, &song, now()).await?;
    assert_eq!(plays().await?, 1);

    play(&user, &song, now()).await?;
    assert_eq!(plays().await?, 2);

    interaction_service::increase_play_count(&song, &user).await?;
    assert_eq!(plays().await?, 3);
    let marker = listening_statistics_service::plays_changed_at_key(user.id);
    assert!(laravel::cache::get::<i64>(&marker).await?.is_some());

    Ok(())
}

// tests/Unit/Services/ListeningStreakCalculatorTest.php, now 2026-10-09 15:00 UTC.

fn streak(app: &Application, now: &str, hours: &[&str], timezone: &str) -> ListeningStreak {
    app.travel_to(now.parse::<Timestamp>().unwrap());
    let hours: Vec<String> = hours.iter().map(|hour| (*hour).to_owned()).collect();

    calculate_streak(&hours, &TimeZone::get(timezone).unwrap())
}

const NOW: &str = "2026-10-09T15:00:00Z";

#[laravel::test]
async fn count_the_current_run_of_days_ending_today(app: Application) {
    let hours = ["2026-10-07T10:00:00Z", "2026-10-08T10:00:00Z", "2026-10-09T10:00:00Z"];

    assert_eq!(streak(&app, NOW, &hours, "UTC").current_days, 3);
}

#[laravel::test]
async fn keep_the_current_run_alive_until_today_ends(app: Application) {
    let hours = ["2026-10-07T10:00:00Z", "2026-10-08T10:00:00Z"];

    assert_eq!(streak(&app, NOW, &hours, "UTC").current_days, 2);
}

#[laravel::test]
async fn end_the_current_run_after_a_missed_day(app: Application) {
    assert_eq!(streak(&app, NOW, &["2026-10-07T10:00:00Z"], "UTC").current_days, 0);
}

#[laravel::test]
async fn find_the_longest_run(app: Application) {
    let hours = [
        "2026-09-01T10:00:00Z",
        "2026-09-02T10:00:00Z",
        "2026-09-03T10:00:00Z",
        "2026-09-10T10:00:00Z",
        "2026-10-09T10:00:00Z",
    ];

    assert_eq!(
        streak(&app, NOW, &hours, "UTC"),
        ListeningStreak {
            current_days: 1,
            longest_days: 3
        }
    );
}

#[laravel::test]
async fn count_days_in_the_listeners_timezone(app: Application) {
    let hours = ["2026-10-08T23:30:00Z", "2026-10-09T10:00:00Z"];

    assert_eq!(streak(&app, NOW, &hours, "Asia/Tokyo").longest_days, 1);
}

// The expected values below are what PHP's calculator returns for the same input.

#[laravel::test]
async fn count_days_across_a_dst_change(app: Application) {
    // New York leaves daylight saving time on November 1: 03:00Z is 23:00 the day before in
    // October, 04:00Z is 23:00 the day before in November, so these are October 30 and 31 and
    // November 1. A fixed offset would make the last one November 2.
    let hours = ["2026-10-31T03:00:00Z", "2026-11-01T03:00:00Z", "2026-11-02T04:00:00Z"];

    assert_eq!(
        streak(&app, "2026-11-02T12:00:00Z", &hours, "America/New_York"),
        ListeningStreak {
            current_days: 3,
            longest_days: 3
        }
    );
}

#[laravel::test]
async fn count_today_in_the_listeners_timezone(app: Application) {
    // 06:00Z and 08:00Z on October 8 are October 7 and 8 in Los Angeles, where it is still
    // October 8 at 05:00Z on the 9th.
    let hours = ["2026-10-08T06:00:00Z", "2026-10-08T08:00:00Z"];
    let now = "2026-10-09T05:00:00Z";

    assert_eq!(
        streak(&app, now, &hours, "America/Los_Angeles"),
        ListeningStreak {
            current_days: 2,
            longest_days: 2
        }
    );
    assert_eq!(
        streak(&app, now, &hours, "UTC"),
        ListeningStreak {
            current_days: 1,
            longest_days: 1
        }
    );
}
