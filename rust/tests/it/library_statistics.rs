//! Port of tests/Feature/LibraryStatisticsTest.php, tests/Unit/Services/LibraryStatisticsServiceTest.php
//! and the LibrarySummaryService integration tests (tests/Integration/Services and
//! tests/Integration/KoelPlus/Services).
//!
//! Rust computes the summaries on every call instead of caching them until PHP's "library changed
//! at" moves (#228), so `summariesAreCachedUntilLibraryChanges` becomes a check that each summary
//! follows the library right away.

use std::sync::Arc;

use app::enums::Edition;
use app::hooks::{self, DEFAULT_PRIORITY, Filter};
use app::models::{
    Genre, JsonText, Organization, Podcast, PodcastState, PodcastUser, RadioStation, Song, User, UserPreferences,
};
use app::queries::Viewer;
use app::services::library_statistics_service::get_statistics;
use app::services::library_summary_service as summary;
use app::services::license::LicenseStatus;
use app::services::token_manager;
use app::values::{LibraryStatistic, LibraryStatisticUnit};
use laravel::db;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

fn without_podcasts_and_radio() -> Application {
    app::testing::configure()
        .with_env("PODCASTS_ENABLED", "false")
        .with_env("RADIO_ENABLED", "false")
        .create()
}

async fn token(user: &User) -> laravel::Result<String> {
    Ok(token_manager::create_token(user, &["*"]).await?.plain_text_token)
}

async fn claim_ownership(owner: &User) -> laravel::Result<()> {
    Organization::find_or_fail(owner.organization_id.clone())
        .await?
        .claim_ownership(owner)
        .await
}

async fn statistics(app: &Application, user: &User) -> laravel::Result<Value> {
    let response = app
        .get("/api/me/library-statistics")
        .token(token(user).await?)
        .header("accept", "application/json")
        .await;
    response.assert_ok();

    Ok(response.json())
}

/// The statistics as `key => value`, in order, as PHP's `pluck('value', 'key')`.
fn values(statistics: &Value) -> Vec<(String, i64)> {
    statistics
        .as_array()
        .unwrap()
        .iter()
        .map(|statistic| {
            let keys: Vec<&str> = statistic.as_object().unwrap().keys().map(String::as_str).collect();
            assert_eq!(keys, ["key", "label", "value", "unit", "used", "limit"]);
            (
                statistic["key"].as_str().unwrap().to_owned(),
                statistic["value"].as_i64().unwrap(),
            )
        })
        .collect()
}

fn pairs(expected: &[(&str, i64)]) -> Vec<(String, i64)> {
    expected
        .iter()
        .map(|(key, value)| ((*key).to_owned(), *value))
        .collect()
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

#[laravel::test]
async fn count_what_the_user_can_play(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    claim_ownership(&User::factory().create().await?).await?;

    Song::factory().count(2).create().await?;

    let podcast = Podcast::factory().create().await?;
    subscribe(&user, &podcast).await?;
    for _ in 0..3 {
        create!(Song::factory().as_episode() { podcast: &podcast }).await?;
    }
    Song::factory().as_episode().create().await?;

    create!(RadioStation::factory() { user_id: user.id }).await?;
    RadioStation::factory().create().await?;

    assert_eq!(
        values(&statistics(&app, &user).await?),
        pairs(&[
            ("songs", 2),
            ("albums", 2),
            ("artists", 2),
            ("podcasts", 1),
            ("episodes", 3),
            ("radio_stations", 1),
        ])
    );

    Ok(())
}

#[laravel::test]
async fn show_the_owner_the_storage_used_by_song_files(app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    claim_ownership(&owner).await?;

    create!(Song::factory() { file_size: 1_000_i64 }).await?;
    create!(Song::factory() { file_size: 500_i64 }).await?;
    create!(Song::factory() { file_size: None::<i64> }).await?;
    create!(Song::factory().as_episode() { file_size: 5_000_i64 }).await?;
    let elsewhere = Organization::factory().create().await?;
    let stranger = create!(User::factory() { organization_id: elsewhere.id.clone() }).await?;
    create!(Song::factory() { owner_id: stranger.id, file_size: 7_000_i64 }).await?;

    let statistics = statistics(&app, &owner).await?;
    assert_eq!(
        statistics.as_array().unwrap().last().unwrap(),
        &json!({
            "key": "storage",
            "label": "Storage used",
            "value": 1_500,
            "unit": "bytes",
            "used": null,
            "limit": null,
        })
    );

    Ok(())
}

#[laravel::test(app = without_podcasts_and_radio)]
async fn leave_out_podcasts_and_radio_when_disabled(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let keys: Vec<String> = get_statistics(&user, Edition::Community)
        .await?
        .into_iter()
        .map(|statistic| statistic.key)
        .collect();
    assert_eq!(keys, ["songs", "albums", "artists"]);

    Ok(())
}

#[laravel::test]
async fn give_guests_no_statistics(app: Application) -> laravel::Result<()> {
    Song::factory().create().await?;
    let guest = User::factory().guest().create().await?;

    assert!(get_statistics(&guest, Edition::Plus).await?.is_empty());
    assert_eq!(statistics(&app, &guest).await?, json!([]));

    Ok(())
}

#[laravel::test]
async fn let_the_list_be_changed_through_the_filter(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    claim_ownership(&user).await?;
    hooks::add_filter(
        Filter::LIBRARY_STATISTICS,
        DEFAULT_PRIORITY,
        |statistics: Vec<LibraryStatistic>, user: &User| {
            let mut statistics: Vec<LibraryStatistic> = statistics
                .into_iter()
                .filter(|statistic| statistic.key != "episodes")
                .map(|statistic| {
                    if statistic.key == "storage" {
                        LibraryStatistic {
                            key: "storage".into(),
                            label: "Storage used".into(),
                            value: 4_096,
                            unit: LibraryStatisticUnit::Bytes,
                            used: Some(4_096),
                            limit: Some(8_192),
                        }
                    } else {
                        statistic
                    }
                })
                .collect();
            statistics.insert(
                0,
                LibraryStatistic {
                    key: "members".into(),
                    label: "Members".into(),
                    value: user.id,
                    unit: LibraryStatisticUnit::Count,
                    used: None,
                    limit: None,
                },
            );
            statistics
        },
    )
    .await?;

    let statistics = statistics(&app, &user).await?;
    let keys: Vec<&str> = statistics
        .as_array()
        .unwrap()
        .iter()
        .map(|statistic| statistic["key"].as_str().unwrap())
        .collect();
    assert_eq!(
        keys,
        ["members", "songs", "albums", "artists", "podcasts", "radio_stations", "storage"]
    );
    assert_eq!(statistics[0]["value"], json!(user.id));
    assert_eq!(statistics[6]["limit"], json!(8_192));

    Ok(())
}

#[laravel::test]
async fn give_guests_no_statistics_even_through_the_filter(_app: Application) -> laravel::Result<()> {
    hooks::add_filter(
        Filter::LIBRARY_STATISTICS,
        DEFAULT_PRIORITY,
        |mut statistics: Vec<LibraryStatistic>, _: &User| {
            statistics.push(LibraryStatistic {
                key: "members".into(),
                label: "Members".into(),
                value: 1,
                unit: LibraryStatisticUnit::Count,
                used: None,
                limit: None,
            });
            statistics
        },
    )
    .await?;
    let guest = User::factory().guest().create().await?;

    assert!(get_statistics(&guest, Edition::Community).await?.is_empty());

    Ok(())
}

#[laravel::test]
async fn refuse_an_unauthenticated_request(app: Application) -> laravel::Result<()> {
    app.get("/api/me/library-statistics")
        .header("accept", "application/json")
        .await
        .assert_status(401);

    Ok(())
}

async fn rock_song(rock: &Genre, length: f64, file_size: i64) -> laravel::Result<()> {
    let song = create!(Song::factory() { length: length, file_size: file_size }).await?;
    db::table("genre_song")
        .insert(db::values! { genre_id: rock.id, song_id: song.id.to_string() })
        .await?;

    Ok(())
}

#[laravel::test]
async fn summaries_follow_the_library(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let rock = create!(Genre::factory() { name: "Rock" }).await?;
    rock_song(&rock, 100.0, 1_000).await?;
    claim_ownership(&user).await?;
    let viewer = Viewer::new(&user, Edition::Community).await?;

    async fn summaries(viewer: &Viewer) -> laravel::Result<(u64, u64, u64, i64, f64, i64)> {
        let genres = summary::get_genre_summaries(viewer).await?;
        let [rock] = genres.as_slice() else {
            panic!("one genre expected, got {genres:?}");
        };

        Ok((
            summary::get_song_count(viewer).await?,
            summary::get_album_count(viewer).await?,
            summary::get_artist_count(viewer).await?,
            summary::get_total_song_file_size(viewer).await?,
            summary::get_total_song_length(viewer).await?,
            rock.song_count,
        ))
    }

    let (songs, albums, artists, size, length, rock_songs) = summaries(&viewer).await?;
    assert_eq!((songs, albums, artists, size, rock_songs), (1, 1, 1, 1_000, 1));
    assert!((length - 100.0).abs() < 0.01);

    rock_song(&rock, 50.0, 500).await?;

    let (songs, albums, artists, size, length, rock_songs) = summaries(&viewer).await?;
    assert_eq!((songs, albums, artists, size, rock_songs), (2, 2, 2, 1_500, 2));
    assert!((length - 150.0).abs() < 0.01);

    Ok(())
}

async fn set_public_media(user: &mut User, include: bool) -> laravel::Result<()> {
    let preferences =
        UserPreferences::from_column(user.preferences.as_deref())?.set("include_public_media", json!(include))?;
    laravel::model::update!(user {
        preferences: preferences.to_column()?
    })
    .await
}

#[laravel::test]
async fn plus_counts_follow_the_public_media_preference(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    let mut viewer = User::factory().create().await?;
    let someone = User::factory().create().await?;
    create!(Song::factory().public() { owner_id: someone.id }).await?;

    set_public_media(&mut viewer, true).await?;
    let plus = Viewer::new(&viewer, Edition::Plus).await?;
    assert_eq!(summary::get_song_count(&plus).await?, 1);
    assert_eq!(summary::get_album_count(&plus).await?, 1);
    assert_eq!(summary::get_artist_count(&plus).await?, 1);
    assert_eq!(
        values(&statistics(&app, &viewer).await?)[..3],
        pairs(&[("songs", 1), ("albums", 1), ("artists", 1)])
    );

    set_public_media(&mut viewer, false).await?;
    let plus = Viewer::new(&viewer, Edition::Plus).await?;
    assert_eq!(summary::get_song_count(&plus).await?, 0);
    assert_eq!(summary::get_album_count(&plus).await?, 0);
    assert_eq!(summary::get_artist_count(&plus).await?, 0);
    assert_eq!(
        values(&statistics(&app, &viewer).await?)[..3],
        pairs(&[("songs", 0), ("albums", 0), ("artists", 0)])
    );

    Ok(())
}
