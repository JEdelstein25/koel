//! Ports of tests/Feature/KoelPlus/Ai's tool tests for issue #143's tools
//! (FindInLibraryToolTest, GetCurrentSongToolTest, GetLibraryStatsToolTest, GetListeningStatsToolTest,
//! GetLyricsToolTest, PlayLeastPlayedToolTest, PlayMostPlayedAlbumToolTest, PlayMostPlayedArtistToolTest,
//! PlaySimilarSongsToolTest, PlaySongsByLyricsToolTest, UpdateAlbumDetailsToolTest,
//! UpdateArtistDetailsToolTest and UpdateSongLyricsToolTest), tests/Unit/Ai/Services/SongRequestResolverTest.php
//! and tests/Unit/Ai/Serializers/AiResultSerializerRegistryTest.php, plus every tool's schema and
//! description against what PHP's tools serialize (rust/tests/fixtures/ai_tools/).
//!
//! The PHP tests that mock a repository (the album search with a year range, the artist search)
//! run real queries here, against data the query matches. The lyrics search runs against a
//! `seed_once` seeder's committed rows, because MariaDB's InnoDB full-text index only sees
//! committed rows, which a test's own inserts aren't.

use std::sync::Arc;

use app::ai::Tool;
use app::ai::context::AiRequestContext;
use app::ai::interval;
use app::ai::php::object_schema;
use app::ai::result::{AiAssistantResult, FavoriteEntities, Outcome};
use app::ai::services::SongRequestResolver;
use app::ai::tools::Parts;
use app::ai::tools::editing::{UpdateAlbumDetails, UpdateArtistDetails};
use app::ai::tools::info::{GetAlbumInfo, GetArtistInfo, GetCurrentSong, GetLibraryStats, GetListeningStats};
use app::ai::tools::library::FindInLibrary;
use app::ai::tools::lyrics::{GetLyrics, UpdateSongLyrics};
use app::ai::tools::playback::{
    PlayAlbum, PlayArtist, PlayFavorites, PlayLeastPlayed, PlayMostPlayed, PlayMostPlayedAlbum,
    PlayMostPlayedArtist, PlayRecentlyAdded, PlayRecentlyAddedAlbum, PlayRecentlyAddedArtist, PlayRecentlyPlayed,
    PlaySimilarSongs, PlaySongs, PlaySongsByGenre, PlaySongsByLyrics,
};
use app::models::FavoriteableType;
use app::models::{Album, Artist, Interaction, Play, Playlist, RadioStation, Song, User};
use app::repositories::{self, songs::SongRow};
use laravel::db::seeder;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

/// The application with the radio turned off, for the `GetCurrentSong` test of that.
fn radio_off() -> Application {
    app::testing::configure().with_env("RADIO_ENABLED", "false").create()
}

/// The application whose database holds, committed, the song the lyrics search matches: MariaDB's
/// InnoDB full-text index doesn't see a test transaction's own inserts, so the seed rows commit
/// through `seed_once` before the test starts.
fn lyrics_fixture_app() -> Application {
    app::testing::configure().seed_once(lyrics_fixture).create()
}

#[seeder]
async fn lyrics_fixture() -> laravel::Result<()> {
    let user = create!(User::factory() { email: "ai-lyrics@example.com" }).await?;
    create!(Song::factory() {
        owner: &user,
        raw_title: "Bohemian Rhapsody",
        raw_lyrics: "Is this the real life? Is this just fantasy?",
    })
    .await?;

    Ok(())
}

/// The shared `AiAssistantResult`, whose `Arc` the test keeps to read the outcome.
fn result() -> Arc<AiAssistantResult> {
    Arc::new(AiAssistantResult::new())
}

/// The `Parts` the tool takes, over the test's result.
fn parts(result: &Arc<AiAssistantResult>) -> Parts {
    Parts::new(result.clone())
}

/// The outcome the tool left, as the action name PHP's `$result->action` holds.
fn action_of(result: &Arc<AiAssistantResult>) -> Option<String> {
    result.outcome().action().map(str::to_owned)
}

async fn context_of(user: &User) -> Arc<AiRequestContext> {
    Arc::new(AiRequestContext::new(user.clone()))
}

/// The outcome's serialized `data`, as `AiController` renders it after the prompt.
async fn serialized(result: &Arc<AiAssistantResult>, user: &User) -> laravel::Result<Value> {
    result.serialize(user).await
}

#[laravel::test]
async fn every_tool_schema_matches_what_php_serializes(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let context = context_of(&user).await;
    let result = result();

    let tools: Vec<(&str, Box<dyn Tool>)> = vec![
        ("FindInLibrary", Box::new(FindInLibrary::new(context.clone(), parts(&result)))),
        ("GetAlbumInfo", Box::new(GetAlbumInfo::new(context.clone(), parts(&result)))),
        ("GetArtistInfo", Box::new(GetArtistInfo::new(context.clone(), parts(&result)))),
        ("GetCurrentSong", Box::new(GetCurrentSong::new(context.clone(), parts(&result)))),
        ("GetLibraryStats", Box::new(GetLibraryStats::new(context.clone(), parts(&result)))),
        ("GetListeningStats", Box::new(GetListeningStats::new(context.clone(), parts(&result)))),
        ("GetLyrics", Box::new(GetLyrics::new(context.clone(), parts(&result)))),
        ("PlayAlbum", Box::new(PlayAlbum::new(context.clone(), parts(&result)))),
        ("PlayArtist", Box::new(PlayArtist::new(context.clone(), parts(&result)))),
        ("PlayFavorites", Box::new(PlayFavorites::new(context.clone(), parts(&result)))),
        ("PlayLeastPlayed", Box::new(PlayLeastPlayed::new(context.clone(), parts(&result)))),
        ("PlayMostPlayed", Box::new(PlayMostPlayed::new(context.clone(), parts(&result)))),
        (
            "PlayMostPlayedAlbum",
            Box::new(PlayMostPlayedAlbum::new(context.clone(), parts(&result))),
        ),
        (
            "PlayMostPlayedArtist",
            Box::new(PlayMostPlayedArtist::new(context.clone(), parts(&result))),
        ),
        ("PlayRecentlyAdded", Box::new(PlayRecentlyAdded::new(context.clone(), parts(&result)))),
        (
            "PlayRecentlyAddedAlbum",
            Box::new(PlayRecentlyAddedAlbum::new(context.clone(), parts(&result))),
        ),
        (
            "PlayRecentlyAddedArtist",
            Box::new(PlayRecentlyAddedArtist::new(context.clone(), parts(&result))),
        ),
        ("PlayRecentlyPlayed", Box::new(PlayRecentlyPlayed::new(context.clone(), parts(&result)))),
        ("PlaySimilarSongs", Box::new(PlaySimilarSongs::new(context.clone(), parts(&result)))),
        ("PlaySongs", Box::new(PlaySongs::new(context.clone(), parts(&result)))),
        ("PlaySongsByGenre", Box::new(PlaySongsByGenre::new(context.clone(), parts(&result)))),
        ("PlaySongsByLyrics", Box::new(PlaySongsByLyrics::new(context.clone(), parts(&result)))),
        ("UpdateAlbumDetails", Box::new(UpdateAlbumDetails::new(context.clone(), parts(&result)))),
        ("UpdateArtistDetails", Box::new(UpdateArtistDetails::new(context.clone(), parts(&result)))),
        ("UpdateSongLyrics", Box::new(UpdateSongLyrics::new(context.clone(), parts(&result)))),
    ];
    assert_eq!(tools.len(), 25, "every tool of the issue's scope has a fixture");

    for (name, tool) in &tools {
        let fixture = std::fs::read_to_string(format!(
            "{}/tests/fixtures/ai_tools/{name}.json",
            env!("CARGO_MANIFEST_DIR")
        ))?;
        assert_eq!(
            object_schema(tool.as_ref()),
            serde_json::from_str::<Value>(&fixture)?,
            "{name}'s schema"
        );
    }

    let descriptions: std::collections::BTreeMap<String, String> = serde_json::from_str(&std::fs::read_to_string(
        format!("{}/tests/fixtures/ai_tools/descriptions.json", env!("CARGO_MANIFEST_DIR")),
    )?)?;

    for (name, tool) in &tools {
        assert_eq!(
            tool.description(),
            descriptions.get(*name).expect(name).as_str(),
            "{name}'s description"
        );
    }

    Ok(())
}

// FindInLibraryToolTest.

/// Carbon's `CarbonInterval::seconds($seconds)->cascade()->forHumans(['parts' => 2])`, as PHP
/// printed it for 42 inputs (the fixture `generate.php` wrote).
#[test]
fn durations_format_as_php_prints_them() {
    let intervals: std::collections::BTreeMap<String, String> = serde_json::from_str(
        &std::fs::read_to_string(format!(
            "{}/tests/fixtures/ai_tools/intervals.json",
            env!("CARGO_MANIFEST_DIR")
        ))
        .expect("intervals.json is readable"),
    )
    .expect("intervals.json is JSON");

    for (seconds, expected) in intervals {
        assert_eq!(interval::for_humans(seconds.parse::<f64>().unwrap()), expected, "{seconds} seconds");
    }
}

#[laravel::test]
async fn find_in_library_lists_albums_in_a_year_range(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { user: &user, raw_name: "Radiohead" }).await?;
    create!(Album::factory() { user: &user, artist: &artist, raw_name: "OK Computer", year: Some(1997) }).await?;
    create!(Album::factory() { user: &user, artist: &artist, raw_name: "Kid A", year: Some(2000) }).await?;

    let tool = FindInLibrary::new(context_of(&user).await, parts(&result()));
    let response = tool.handle(&json!({ "type": "albums", "from_year": 1997, "to_year": 1997 })).await?;

    assert!(response.contains("OK Computer by Radiohead (1997)"), "{response}");
    assert!(!response.contains("Kid A"), "{response}");

    Ok(())
}

#[laravel::test]
async fn find_in_library_matches_both_the_query_and_the_year_range(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { user: &user, raw_name: "Radiohead" }).await?;
    create!(Album::factory() { user: &user, artist: &artist, raw_name: "Anthology", year: Some(1997) }).await?;
    create!(Album::factory() { user: &user, artist: &artist, raw_name: "Anthology Live", year: Some(2000) }).await?;

    let tool = FindInLibrary::new(context_of(&user).await, parts(&result()));
    let response = tool.handle(&json!({ "type": "albums", "query": "anthology", "from_year": 1997 })).await?;

    assert_eq!(response, "Found 1 result(s):\n- Anthology by Radiohead (1997)");

    Ok(())
}

#[laravel::test]
async fn find_in_library_says_there_may_be_more_when_the_result_limit_is_reached(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { user: &user }).await?;
    for _ in 0..30 {
        create!(Album::factory() { user: &user, artist: &artist, year: Some(1997) }).await?;
    }

    let tool = FindInLibrary::new(context_of(&user).await, parts(&result()));
    let response = tool.handle(&json!({ "type": "albums", "from_year": 1997 })).await?;

    assert!(response.contains("Found 25 result(s)"), "{response}");
    assert!(response.ends_with("Only the first 25 are listed; there may be more."), "{response}");

    Ok(())
}

#[laravel::test]
async fn find_in_library_lists_artists_matching_the_query(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    create!(Artist::factory() { user: &user, raw_name: "Björk" }).await?;

    let tool = FindInLibrary::new(context_of(&user).await, parts(&result()));
    let response = tool.handle(&json!({ "type": "artists", "query": "Björk" })).await?;

    assert_eq!(response, "Found 1 result(s):\n- Björk");

    Ok(())
}

#[laravel::test]
async fn find_in_library_reports_no_matches(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let tool = FindInLibrary::new(context_of(&user).await, parts(&result()));
    let response = tool.handle(&json!({ "type": "albums" })).await?;

    assert_eq!(response, "Nothing in the library matches.");

    Ok(())
}

// GetCurrentSongToolTest.

#[laravel::test]
async fn get_current_song_answers_the_current_song(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() {
        owner: &user,
        raw_title: "Bohemian Rhapsody",
        artist_name: "Queen",
        album_name: "A Night at the Opera",
    })
    .await?;

    let tool = GetCurrentSong::new(
        Arc::new(AiRequestContext::new(user.clone()).with_current_song(song.id.as_str())),
        parts(&result()),
    );
    let response = tool.handle(&json!({})).await?;

    assert!(response.contains("Bohemian Rhapsody"), "{response}");
    assert!(response.contains("Queen"), "{response}");
    assert!(response.contains("A Night at the Opera"), "{response}");

    Ok(())
}

#[laravel::test]
async fn get_current_song_answers_the_current_radio_station(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let station = create!(RadioStation::factory() { user: &user, name: "Jazz FM" }).await?;

    let tool = GetCurrentSong::new(
        Arc::new(AiRequestContext::new(user.clone()).with_current_radio_station(station.id.as_str())),
        parts(&result()),
    );
    let response = tool.handle(&json!({})).await?;

    assert!(response.contains("Jazz FM"), "{response}");
    assert!(response.contains("radio station"), "{response}");

    Ok(())
}

#[laravel::test]
async fn get_current_song_prefers_the_radio_station_over_the_song(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner: &user, raw_title: "Some Song" }).await?;
    let station = create!(RadioStation::factory() { user: &user, name: "Rock Radio" }).await?;

    let tool = GetCurrentSong::new(
        Arc::new(
            AiRequestContext::new(user.clone())
                .with_current_song(song.id.as_str())
                .with_current_radio_station(station.id.as_str()),
        ),
        parts(&result()),
    );
    let response = tool.handle(&json!({})).await?;

    assert!(response.contains("Rock Radio"), "{response}");
    assert!(!response.contains("Some Song"), "{response}");

    Ok(())
}

#[laravel::test]
async fn get_current_song_ignores_a_radio_station_the_user_cannot_access(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let stranger = User::factory().create().await?;
    let station = create!(RadioStation::factory() { user: &stranger, name: "Secret FM", is_public: false }).await?;

    let tool = GetCurrentSong::new(
        Arc::new(AiRequestContext::new(user.clone()).with_current_radio_station(station.id.as_str())),
        parts(&result()),
    );
    let response = tool.handle(&json!({})).await?;

    assert!(!response.contains("Secret FM"), "{response}");

    Ok(())
}

#[laravel::test(app = radio_off)]
async fn get_current_song_ignores_the_radio_station_when_the_radio_is_disabled(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner: &user, raw_title: "Some Song" }).await?;
    let station = create!(RadioStation::factory() { user: &user, name: "Rock Radio" }).await?;

    let tool = GetCurrentSong::new(
        Arc::new(
            AiRequestContext::new(user.clone())
                .with_current_song(song.id.as_str())
                .with_current_radio_station(station.id.as_str()),
        ),
        parts(&result()),
    );
    let response = tool.handle(&json!({})).await?;

    assert!(response.contains("Some Song"), "{response}");
    assert!(!response.contains("Rock Radio"), "{response}");

    Ok(())
}

#[laravel::test]
async fn get_current_song_answers_nothing_playing_without_a_context(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let tool = GetCurrentSong::new(context_of(&user).await, parts(&result()));
    let response = tool.handle(&json!({})).await?;

    assert!(response.contains("Nothing is currently playing"), "{response}");

    Ok(())
}

// GetLibraryStatsToolTest.

#[laravel::test]
async fn get_library_stats_describes_the_size_and_the_genres(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    for _ in 0..3 {
        create!(Song::factory() { owner: &user })
            .await?
            .sync_genres("Shoegaze")
            .await?;
    }

    let tool = GetLibraryStats::new(context_of(&user).await, parts(&result()));
    let response = tool.handle(&json!({})).await?;

    assert!(response.contains("3 song(s)"), "{response}");
    assert!(response.contains("Shoegaze: 3 song(s)"), "{response}");

    Ok(())
}

#[laravel::test]
async fn get_library_stats_reports_an_empty_library(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let tool = GetLibraryStats::new(context_of(&user).await, parts(&result()));
    let response = tool.handle(&json!({})).await?;

    assert_eq!(response, "The library has no songs yet.");

    Ok(())
}

// GetListeningStatsToolTest.

#[laravel::test]
async fn get_listening_stats_lists_the_top_songs_of_the_period(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner: &user, raw_title: "Only Shallow" }).await?;
    for _ in 0..2 {
        create!(Play::factory() { user_id: user.id, song_id: &song.id }).await?;
    }

    let tool = GetListeningStats::new(context_of(&user).await, parts(&result()));
    let response = tool.handle(&json!({ "period": "week" })).await?;

    assert!(response.contains("2 play(s)"), "{response}");
    assert!(
        response.contains(&format!("Only Shallow by {} (2 play(s))", song.artist_name.as_deref().unwrap_or_default())),
        "{response}"
    );

    Ok(())
}

#[laravel::test]
async fn get_listening_stats_reports_a_period_without_listening(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let tool = GetListeningStats::new(context_of(&user).await, parts(&result()));
    let response = tool.handle(&json!({ "period": "year" })).await?;

    assert_eq!(response, "No listening history for this period.");

    Ok(())
}

// GetLyricsToolTest.

#[laravel::test]
async fn get_lyrics_answers_the_lyrics_of_the_currently_playing_song(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() {
        owner: &user,
        raw_title: "Bohemian Rhapsody",
        raw_lyrics: "Is this the real life?\nIs this just fantasy?",
    })
    .await?;
    let result = result();

    let tool = GetLyrics::new(
        Arc::new(AiRequestContext::new(user.clone()).with_current_song(song.id.as_str())),
        parts(&result),
    );
    let response = tool.handle(&json!({})).await?;

    assert_eq!(action_of(&result).as_deref(), Some("show_lyrics"));
    let Outcome::ShowLyrics { lyrics } = result.outcome() else {
        panic!("show_lyrics outcome");
    };
    assert!(lyrics.contains("Is this the real life?"), "{lyrics}");
    assert!(response.contains("Bohemian Rhapsody"), "{response}");

    Ok(())
}

#[laravel::test]
async fn get_lyrics_answers_no_lyrics_available(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner: &user, raw_title: "Instrumental Track", raw_lyrics: "" }).await?;
    let result = result();

    let tool = GetLyrics::new(
        Arc::new(AiRequestContext::new(user.clone()).with_current_song(song.id.as_str())),
        parts(&result),
    );
    let response = tool.handle(&json!({})).await?;

    assert_eq!(action_of(&result), None);
    assert!(response.contains("No lyrics available"), "{response}");
    assert!(response.contains("Instrumental Track"), "{response}");

    Ok(())
}

#[laravel::test]
async fn get_lyrics_answers_an_error_without_a_song(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let result = result();

    let tool = GetLyrics::new(context_of(&user).await, parts(&result));
    let response = tool.handle(&json!({})).await?;

    assert_eq!(action_of(&result), None);
    assert!(response.contains("Could not find"), "{response}");

    Ok(())
}

// PlayLeastPlayedToolTest.

#[laravel::test]
async fn play_least_played_plays_the_least_played_songs(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let never_played = create!(Song::factory() { owner: &user }).await?;
    let rarely_played = create!(Song::factory() { owner: &user }).await?;
    create!(Interaction::factory() { user_id: user.id, song_id: &rarely_played.id, play_count: 1 }).await?;
    let heavily_played = create!(Song::factory() { owner: &user }).await?;
    create!(Interaction::factory() { user_id: user.id, song_id: &heavily_played.id, play_count: 100 }).await?;
    let result = result();

    let tool = PlayLeastPlayed::new(context_of(&user).await, parts(&result));
    let response = tool.handle(&json!({ "limit": 2 })).await?;

    assert_eq!(action_of(&result).as_deref(), Some("play_songs"));
    let Outcome::PlaySongs { songs, .. } = result.outcome() else {
        panic!("play_songs outcome");
    };
    assert_eq!(songs.len(), 2);
    let ids: Vec<String> = songs.iter().map(|song| song.id.to_string()).collect();
    assert!(ids.contains(&never_played.id.to_string()));
    assert!(ids.contains(&rarely_played.id.to_string()));
    assert!(!ids.contains(&heavily_played.id.to_string()));
    assert!(response.contains("rarely or never played"), "{response}");

    Ok(())
}

#[laravel::test]
async fn play_least_played_answers_an_error_when_the_library_is_empty(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let result = result();

    let tool = PlayLeastPlayed::new(context_of(&user).await, parts(&result));
    let response = tool.handle(&json!({})).await?;

    assert_eq!(action_of(&result), None);
    assert!(response.contains("No songs found"), "{response}");

    Ok(())
}

#[laravel::test]
async fn play_least_played_queues_instead_of_playing(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    for _ in 0..3 {
        create!(Song::factory() { owner: &user }).await?;
    }
    let result = result();

    let tool = PlayLeastPlayed::new(context_of(&user).await, parts(&result));
    let response = tool.handle(&json!({ "queue": true })).await?;

    assert_eq!(action_of(&result).as_deref(), Some("play_songs"));
    let Outcome::PlaySongs { queue, .. } = result.outcome() else {
        panic!("play_songs outcome");
    };
    assert!(queue);
    assert!(response.contains("Added"), "{response}");
    assert!(response.contains("queue"), "{response}");

    Ok(())
}

// PlayMostPlayedAlbumToolTest.

#[laravel::test]
async fn play_most_played_album_plays_the_most_played_album(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let album = create!(Album::factory() { user: &user }).await?;
    for _ in 0..3 {
        let song = create!(Song::factory() { album: &album, owner: &user }).await?;
        create!(Interaction::factory() { user_id: user.id, song_id: &song.id, play_count: 10 }).await?;
    }
    let result = result();

    let tool = PlayMostPlayedAlbum::new(context_of(&user).await, parts(&result));
    let response = tool.handle(&json!({})).await?;

    assert_eq!(action_of(&result).as_deref(), Some("play_songs"));
    let Outcome::PlaySongs { songs, .. } = result.outcome() else {
        panic!("play_songs outcome");
    };
    assert_eq!(songs.len(), 3);
    assert!(response.contains(album.name().as_str()), "{response}");

    Ok(())
}

#[laravel::test]
async fn play_most_played_album_answers_an_error_without_play_history(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let result = result();

    let tool = PlayMostPlayedAlbum::new(context_of(&user).await, parts(&result));
    let response = tool.handle(&json!({})).await?;

    assert_eq!(action_of(&result), None);
    assert!(response.contains("No play history"), "{response}");

    Ok(())
}

#[laravel::test]
async fn play_most_played_album_queues_instead_of_playing(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let album = create!(Album::factory() { user: &user }).await?;
    for _ in 0..2 {
        let song = create!(Song::factory() { album: &album, owner: &user }).await?;
        create!(Interaction::factory() { user_id: user.id, song_id: &song.id, play_count: 5 }).await?;
    }
    let result = result();

    let tool = PlayMostPlayedAlbum::new(context_of(&user).await, parts(&result));
    let response = tool.handle(&json!({ "queue": true })).await?;

    assert_eq!(action_of(&result).as_deref(), Some("play_songs"));
    let Outcome::PlaySongs { queue, .. } = result.outcome() else {
        panic!("play_songs outcome");
    };
    assert!(queue);
    assert!(response.contains("Added"), "{response}");
    assert!(response.contains("queue"), "{response}");

    Ok(())
}

// PlayMostPlayedArtistToolTest.

#[laravel::test]
async fn play_most_played_artist_plays_the_most_played_artist(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { user: &user }).await?;
    let album = create!(Album::factory() { user: &user, artist: &artist }).await?;
    for _ in 0..3 {
        let song = create!(Song::factory() { album: &album, artist: &artist, owner: &user }).await?;
        create!(Interaction::factory() { user_id: user.id, song_id: &song.id, play_count: 10 }).await?;
    }
    let result = result();

    let tool = PlayMostPlayedArtist::new(context_of(&user).await, parts(&result));
    let response = tool.handle(&json!({})).await?;

    assert_eq!(action_of(&result).as_deref(), Some("play_songs"));
    let Outcome::PlaySongs { songs, .. } = result.outcome() else {
        panic!("play_songs outcome");
    };
    assert_eq!(songs.len(), 3);
    assert!(response.contains(artist.name().as_str()), "{response}");

    Ok(())
}

#[laravel::test]
async fn play_most_played_artist_answers_an_error_without_play_history(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let result = result();

    let tool = PlayMostPlayedArtist::new(context_of(&user).await, parts(&result));
    let response = tool.handle(&json!({})).await?;

    assert_eq!(action_of(&result), None);
    assert!(response.contains("No play history"), "{response}");

    Ok(())
}

#[laravel::test]
async fn play_most_played_artist_queues_instead_of_playing(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { user: &user }).await?;
    let album = create!(Album::factory() { user: &user, artist: &artist }).await?;
    for _ in 0..2 {
        let song = create!(Song::factory() { album: &album, artist: &artist, owner: &user }).await?;
        create!(Interaction::factory() { user_id: user.id, song_id: &song.id, play_count: 5 }).await?;
    }
    let result = result();

    let tool = PlayMostPlayedArtist::new(context_of(&user).await, parts(&result));
    let response = tool.handle(&json!({ "queue": true })).await?;

    assert_eq!(action_of(&result).as_deref(), Some("play_songs"));
    let Outcome::PlaySongs { queue, .. } = result.outcome() else {
        panic!("play_songs outcome");
    };
    assert!(queue);
    assert!(response.contains("Added"), "{response}");
    assert!(response.contains("queue"), "{response}");

    Ok(())
}

// PlaySimilarSongsToolTest.

#[laravel::test]
async fn play_similar_songs_finds_songs_by_the_artist(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let reference = create!(Song::factory() { owner: &user, raw_title: "One" }).await?;
    let artist = Artist::find_or_fail(reference.artist_id.clone().expect("an artist")).await?;
    let album = create!(Album::factory() { user: &user, artist: &artist }).await?;
    create!(Song::factory() { album: &album, artist: &artist, owner: &user, raw_title: "Two" }).await?;
    create!(Song::factory() { owner: &user, raw_title: "Unrelated" }).await?;
    let result = result();

    let tool = PlaySimilarSongs::new(
        Arc::new(AiRequestContext::new(user.clone()).with_current_song(reference.id.as_str())),
        parts(&result),
    );
    let response = tool.handle(&json!({})).await?;

    assert_eq!(action_of(&result).as_deref(), Some("play_songs"));
    let Outcome::PlaySongs { songs, .. } = result.outcome() else {
        panic!("play_songs outcome");
    };
    assert_eq!(songs.len(), 1);
    assert_eq!(songs[0].title(), "Two");
    assert!(response.contains("One"), "{response}");

    Ok(())
}

#[laravel::test]
async fn play_similar_songs_finds_songs_by_the_genre(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let reference = create!(Song::factory() { owner: &user, raw_title: "Rock Song" }).await?;
    reference.sync_genres("Rock").await?;
    let similar = create!(Song::factory() { owner: &user, raw_title: "Another Rock Song" }).await?;
    similar.sync_genres("Rock").await?;
    create!(Song::factory() { owner: &user, raw_title: "Jazz Song" }).await?;
    let result = result();

    let tool = PlaySimilarSongs::new(
        Arc::new(AiRequestContext::new(user.clone()).with_current_song(reference.id.as_str())),
        parts(&result),
    );
    tool.handle(&json!({})).await?;

    assert_eq!(action_of(&result).as_deref(), Some("play_songs"));
    let Outcome::PlaySongs { songs, .. } = result.outcome() else {
        panic!("play_songs outcome");
    };
    assert!(!songs.is_empty());
    let titles: Vec<String> = songs.iter().map(|song| song.title()).collect();
    assert!(titles.contains(&"Another Rock Song".to_owned()), "{titles:?}");
    assert!(!titles.contains(&"Jazz Song".to_owned()), "{titles:?}");

    Ok(())
}

#[laravel::test]
async fn play_similar_songs_answers_not_found_without_similar_songs(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner: &user, raw_title: "Lonely Song" }).await?;
    let result = result();

    let tool = PlaySimilarSongs::new(
        Arc::new(AiRequestContext::new(user.clone()).with_current_song(song.id.as_str())),
        parts(&result),
    );
    let response = tool.handle(&json!({})).await?;

    assert_eq!(action_of(&result), None);
    assert!(response.contains("No similar songs"), "{response}");

    Ok(())
}

#[laravel::test]
async fn play_similar_songs_answers_an_error_without_a_song(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let result = result();

    let tool = PlaySimilarSongs::new(context_of(&user).await, parts(&result));
    let response = tool.handle(&json!({})).await?;

    assert_eq!(action_of(&result), None);
    assert!(response.contains("Could not determine"), "{response}");

    Ok(())
}

// PlaySongsByLyricsToolTest.

#[laravel::test(app = lyrics_fixture_app)]
async fn play_songs_by_lyrics_finds_the_songs(_app: Application) -> laravel::Result<()> {
    let user = User::first_where(User::email.eq("ai-lyrics@example.com")).await?.expect("the seeded user");
    let result = result();

    let tool = PlaySongsByLyrics::new(context_of(&user).await, parts(&result));
    let response = tool.handle(&json!({ "lyrics": "real life" })).await?;

    assert_eq!(action_of(&result).as_deref(), Some("play_songs"));
    let Outcome::PlaySongs { songs, .. } = result.outcome() else {
        panic!("play_songs outcome");
    };
    assert!(!songs.is_empty());
    assert!(response.contains("Bohemian Rhapsody"), "{response}");

    Ok(())
}

#[laravel::test]
async fn play_songs_by_lyrics_answers_not_found_without_a_match(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let result = result();

    let tool = PlaySongsByLyrics::new(context_of(&user).await, parts(&result));
    let response = tool.handle(&json!({ "lyrics": "zzzznonexistentgibberishxyz" })).await?;

    assert_eq!(action_of(&result), None);
    assert!(response.contains("No songs found"), "{response}");

    Ok(())
}

// UpdateSongLyricsToolTest.

#[laravel::test]
async fn update_song_lyrics_updates_the_currently_playing_song(_app: Application) -> laravel::Result<()> {
    // An admin: this is Community, whose edit rule takes ManageSongs (PHP's test runs Plus, whose
    // rule takes the song's owner).
    let user = User::factory().admin().create().await?;
    let song = create!(Song::factory() { owner: &user, raw_title: "Stairway to Heaven", raw_lyrics: "" }).await?;
    let result = result();

    let tool = UpdateSongLyrics::new(
        Arc::new(AiRequestContext::new(user.clone()).with_current_song(song.id.as_str())),
        parts(&result),
    );
    let response = tool.handle(&json!({ "lyrics": "There's a lady who's sure all that glitters is gold" })).await?;

    let fresh = Song::find_or_fail(song.id.clone()).await?;
    assert!(response.contains("Stairway to Heaven"), "{response}");
    assert_eq!(fresh.lyrics(), "There's a lady who's sure all that glitters is gold");
    assert_eq!(action_of(&result).as_deref(), Some("update_lyrics"));
    let Outcome::UpdateLyrics { lyrics, song: updated } = result.outcome() else {
        panic!("update_lyrics outcome");
    };
    assert_eq!(lyrics, fresh.lyrics());
    assert_eq!(updated.expect("the song").id, fresh.id);

    Ok(())
}

#[laravel::test]
async fn update_song_lyrics_overwrites_the_existing_lyrics(_app: Application) -> laravel::Result<()> {
    // An admin: this is Community, whose edit rule takes ManageSongs.
    let user = User::factory().admin().create().await?;
    let song = create!(Song::factory() { owner: &user, raw_title: "Hotel California", raw_lyrics: "Old lyrics here" }).await?;
    let result = result();

    let tool = UpdateSongLyrics::new(
        Arc::new(AiRequestContext::new(user.clone()).with_current_song(song.id.as_str())),
        parts(&result),
    );
    tool.handle(&json!({ "lyrics": "On a dark desert highway" })).await?;

    let fresh = Song::find_or_fail(song.id.clone()).await?;
    assert_eq!(fresh.lyrics(), "On a dark desert highway");

    Ok(())
}

#[laravel::test]
async fn update_song_lyrics_answers_an_error_without_a_song(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let result = result();

    let tool = UpdateSongLyrics::new(context_of(&user).await, parts(&result));
    let response = tool.handle(&json!({ "lyrics": "Some lyrics" })).await?;

    assert!(response.contains("Could not find"), "{response}");

    Ok(())
}

#[laravel::test]
async fn update_song_lyrics_answers_an_error_when_the_query_finds_nothing(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let result = result();

    let tool = UpdateSongLyrics::new(context_of(&user).await, parts(&result));
    let response = tool.handle(&json!({ "lyrics": "Some lyrics", "query": "zzzznonexistentsongxyz" })).await?;

    assert!(response.contains("Could not find"), "{response}");

    Ok(())
}

#[laravel::test]
async fn update_song_lyrics_refuses_to_edit_someone_elses_song(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory().public() { raw_lyrics: "Original lyrics" }).await?;
    let result = result();

    let tool = UpdateSongLyrics::new(
        Arc::new(AiRequestContext::new(user.clone()).with_current_song(song.id.as_str())),
        parts(&result),
    );
    tool.handle(&json!({ "lyrics": "Overwritten" })).await?;

    let fresh = Song::find_or_fail(song.id.clone()).await?;
    assert_eq!(fresh.lyrics(), "Original lyrics");
    assert_eq!(action_of(&result), None);

    Ok(())
}

// UpdateAlbumDetailsToolTest.

#[laravel::test]
async fn update_album_details_renames_the_album(_app: Application) -> laravel::Result<()> {
    let user = User::factory().admin().create().await?;
    let album = create!(Album::factory() { user: &user, raw_name: "Old Album" }).await?;
    let result = result();

    let tool = UpdateAlbumDetails::new(context_of(&user).await, parts(&result));
    let response = tool.handle(&json!({ "query": "Old Album", "name": "New Album" })).await?;

    let fresh = Album::find_or_fail(album.id.clone()).await?;
    assert!(response.contains("name to \"New Album\""), "{response}");
    assert_eq!(fresh.name(), "New Album");
    assert_eq!(action_of(&result).as_deref(), Some("update_album"));

    Ok(())
}

#[laravel::test]
async fn update_album_details_updates_the_year(_app: Application) -> laravel::Result<()> {
    let user = User::factory().admin().create().await?;
    let album = create!(Album::factory() { user: &user, raw_name: "My Album", year: None }).await?;
    let result = result();

    let tool = UpdateAlbumDetails::new(context_of(&user).await, parts(&result));
    let response = tool.handle(&json!({ "query": "My Album", "year": 1999 })).await?;

    let fresh = Album::find_or_fail(album.id.clone()).await?;
    assert!(response.contains("year to 1999"), "{response}");
    assert_eq!(fresh.year, Some(1999));
    assert_eq!(action_of(&result).as_deref(), Some("update_album"));

    Ok(())
}

#[laravel::test]
async fn update_album_details_updates_the_name_and_the_year(_app: Application) -> laravel::Result<()> {
    let user = User::factory().admin().create().await?;
    let album = create!(Album::factory() { user: &user, raw_name: "Old Album", year: Some(2000) }).await?;
    let result = result();

    let tool = UpdateAlbumDetails::new(context_of(&user).await, parts(&result));
    let response = tool.handle(&json!({ "query": "Old Album", "name": "New Album", "year": 2024 })).await?;

    let fresh = Album::find_or_fail(album.id.clone()).await?;
    assert!(response.contains("name to \"New Album\""), "{response}");
    assert!(response.contains("year to 2024"), "{response}");
    assert_eq!(fresh.name(), "New Album");
    assert_eq!(fresh.year, Some(2024));

    Ok(())
}

#[laravel::test]
async fn update_album_details_answers_an_error_when_the_album_is_not_found(_app: Application) -> laravel::Result<()> {
    let user = User::factory().admin().create().await?;
    let result = result();

    let tool = UpdateAlbumDetails::new(context_of(&user).await, parts(&result));
    let response = tool.handle(&json!({ "query": "Nonexistent", "name": "Whatever" })).await?;

    assert!(response.contains("No album matching"), "{response}");
    assert_eq!(action_of(&result), None);

    Ok(())
}

#[laravel::test]
async fn update_album_details_answers_no_changes_when_nothing_is_provided(_app: Application) -> laravel::Result<()> {
    let user = User::factory().admin().create().await?;
    create!(Album::factory() { user: &user, raw_name: "My Album" }).await?;
    let result = result();

    let tool = UpdateAlbumDetails::new(context_of(&user).await, parts(&result));
    let response = tool.handle(&json!({ "query": "My Album" })).await?;

    assert!(response.contains("No changes"), "{response}");

    Ok(())
}

#[laravel::test]
async fn update_album_details_lets_a_non_owner_find_nothing(_app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let other = User::factory().create().await?;
    let album = create!(Album::factory() { user: &owner, raw_name: "My Album" }).await?;
    let result = result();

    let tool = UpdateAlbumDetails::new(context_of(&other).await, parts(&result));
    let response = tool.handle(&json!({ "query": "My Album", "name": "Hacked" })).await?;

    let fresh = Album::find_or_fail(album.id.clone()).await?;
    assert!(response.contains("No album matching"), "{response}");
    assert_eq!(fresh.name(), "My Album");
    assert_eq!(action_of(&result), None);

    Ok(())
}

// UpdateArtistDetailsToolTest.

#[laravel::test]
async fn update_artist_details_renames_the_artist(_app: Application) -> laravel::Result<()> {
    let user = User::factory().admin().create().await?;
    let artist = create!(Artist::factory() { user: &user, raw_name: "Beetles" }).await?;
    let result = result();

    let tool = UpdateArtistDetails::new(context_of(&user).await, parts(&result));
    let response = tool.handle(&json!({ "current_name": "Beetles", "new_name": "Beatles" })).await?;

    let fresh = Artist::find_or_fail(artist.id.clone()).await?;
    assert!(response.contains("Renamed"), "{response}");
    assert!(response.contains("Beetles"), "{response}");
    assert!(response.contains("Beatles"), "{response}");
    assert_eq!(fresh.name(), "Beatles");
    assert_eq!(action_of(&result).as_deref(), Some("update_artist"));

    Ok(())
}

#[laravel::test]
async fn update_artist_details_answers_an_error_when_the_artist_is_not_found(_app: Application) -> laravel::Result<()> {
    let user = User::factory().admin().create().await?;
    let result = result();

    let tool = UpdateArtistDetails::new(context_of(&user).await, parts(&result));
    let response = tool.handle(&json!({ "current_name": "Nonexistent", "new_name": "Whatever" })).await?;

    assert!(response.contains("No artist matching"), "{response}");
    assert_eq!(action_of(&result), None);

    Ok(())
}

#[laravel::test]
async fn update_artist_details_lets_a_non_owner_find_nothing(_app: Application) -> laravel::Result<()> {
    let owner = User::factory().create().await?;
    let other = User::factory().create().await?;
    let artist = create!(Artist::factory() { user: &owner, raw_name: "My Artist" }).await?;
    let result = result();

    let tool = UpdateArtistDetails::new(context_of(&other).await, parts(&result));
    let response = tool.handle(&json!({ "current_name": "My Artist", "new_name": "Hacked" })).await?;

    let fresh = Artist::find_or_fail(artist.id.clone()).await?;
    assert!(response.contains("No artist matching"), "{response}");
    assert_eq!(fresh.name(), "My Artist");
    assert_eq!(action_of(&result), None);

    Ok(())
}

// SongRequestResolverTest.

#[laravel::test]
async fn the_resolver_resolves_a_song_by_the_query(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner: &user, raw_title: "Bohemian Rhapsody" }).await?;

    let resolved = SongRequestResolver::resolve_song(
        &json!({ "query": "bohemian" }),
        &AiRequestContext::new(user.clone()),
        "query",
    )
    .await?;

    assert_eq!(resolved.expect("a song").id, song.id);

    Ok(())
}

#[laravel::test]
async fn the_resolver_resolves_a_song_by_the_current_song_id(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner: &user }).await?;

    let resolved = SongRequestResolver::resolve_song(
        &json!({}),
        &AiRequestContext::new(user.clone()).with_current_song(song.id.as_str()),
        "query",
    )
    .await?;

    assert_eq!(resolved.expect("a song").id, song.id);

    Ok(())
}

#[laravel::test]
async fn the_resolver_resolves_nothing_without_a_query_or_a_current_song(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let resolved =
        SongRequestResolver::resolve_song(&json!({}), &AiRequestContext::new(user.clone()), "query").await?;

    assert!(resolved.is_none());

    Ok(())
}

#[laravel::test]
async fn the_resolver_prefers_the_query_over_the_current_song(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let current = create!(Song::factory() { owner: &user, raw_title: "Current" }).await?;
    let queried = create!(Song::factory() { owner: &user, raw_title: "Queried" }).await?;

    let resolved = SongRequestResolver::resolve_song(
        &json!({ "query": "queried" }),
        &AiRequestContext::new(user.clone()).with_current_song(current.id.as_str()),
        "query",
    )
    .await?;

    assert_eq!(resolved.expect("a song").id, queried.id);

    Ok(())
}

#[laravel::test]
async fn the_resolver_takes_a_custom_query_key(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner: &user, raw_title: "A Test Song" }).await?;

    let resolved = SongRequestResolver::resolve_song(
        &json!({ "song_title": "test" }),
        &AiRequestContext::new(user.clone()),
        "song_title",
    )
    .await?;

    assert_eq!(resolved.expect("a song").id, song.id);

    Ok(())
}

#[laravel::test]
async fn the_resolver_resolves_songs_by_the_query(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    for index in 1..=3 {
        create!(Song::factory() { owner: &user, raw_title: format!("Rock Song {index}") }).await?;
    }

    let resolved = SongRequestResolver::resolve_songs(
        &json!({ "song_query": "rock" }),
        &AiRequestContext::new(user.clone()),
        "song_query",
        10,
    )
    .await?;

    assert_eq!(resolved.len(), 3);

    Ok(())
}

#[laravel::test]
async fn the_resolver_resolves_songs_by_the_current_song_id(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner: &user }).await?;

    let resolved = SongRequestResolver::resolve_songs(
        &json!({}),
        &AiRequestContext::new(user.clone()).with_current_song(song.id.as_str()),
        "query",
        10,
    )
    .await?;

    assert_eq!(resolved.len(), 1);
    assert_eq!(resolved[0].id, song.id);

    Ok(())
}

#[laravel::test]
async fn the_resolver_resolves_no_songs_without_a_query_or_a_current_song(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let resolved =
        SongRequestResolver::resolve_songs(&json!({}), &AiRequestContext::new(user.clone()), "query", 10).await?;

    assert!(resolved.is_empty());

    Ok(())
}

#[laravel::test]
async fn the_resolver_resolves_no_songs_when_the_current_song_is_not_found(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let resolved = SongRequestResolver::resolve_songs(
        &json!({}),
        &AiRequestContext::new(user.clone()).with_current_song("nonexistent"),
        "query",
        10,
    )
    .await?;

    assert!(resolved.is_empty());

    Ok(())
}

#[laravel::test]
async fn the_resolver_resolves_songs_with_a_custom_limit(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    for index in 1..=5 {
        create!(Song::factory() { owner: &user, raw_title: format!("Jazz Song {index}") }).await?;
    }

    let resolved = SongRequestResolver::resolve_songs(
        &json!({ "song_query": "jazz" }),
        &AiRequestContext::new(user.clone()),
        "song_query",
        5,
    )
    .await?;

    assert_eq!(resolved.len(), 5);

    Ok(())
}

// AiResultSerializerRegistryTest.

#[laravel::test]
async fn the_registry_serializes_play_songs(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = owned_songs(&user, 2).await?;
    let result = result();
    result.set(Outcome::PlaySongs { songs, queue: true });

    let serialized = serialized(&result, &user).await?;

    assert!(serialized.get("songs").is_some(), "{serialized}");
    assert_eq!(serialized["queue"], json!(true));

    Ok(())
}

#[laravel::test]
async fn the_registry_serializes_play_songs_with_the_queue_defaulting_to_false(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = owned_songs(&user, 1).await?;
    let result = result();
    result.set(Outcome::PlaySongs { songs, queue: false });

    let serialized = serialized(&result, &user).await?;

    assert_eq!(serialized["queue"], json!(false));

    Ok(())
}

#[laravel::test]
async fn the_registry_serializes_suggest_songs(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = owned_songs(&user, 3).await?;
    let result = result();
    result.set(Outcome::SuggestSongs { songs, list: "some formatted list".to_owned() });

    let serialized = serialized(&result, &user).await?;

    assert!(serialized.get("songs").is_some(), "{serialized}");
    assert_eq!(serialized["list"], json!("some formatted list"));

    Ok(())
}

#[laravel::test]
async fn the_registry_serializes_suggest_songs_with_the_list_defaulting_to_empty(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = owned_songs(&user, 1).await?;
    let result = result();
    result.set(Outcome::SuggestSongs { songs, list: String::new() });

    let serialized = serialized(&result, &user).await?;

    assert_eq!(serialized["list"], json!(""));

    Ok(())
}

#[laravel::test]
async fn the_registry_serializes_adding_songs_to_the_favorites(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = owned_songs(&user, 2).await?;
    let result = result();
    result.set(Outcome::Favorite {
        action: "add_to_favorites",
        kind: FavoriteableType::Playable,
        entities: FavoriteEntities::Songs(songs),
    });

    let serialized = serialized(&result, &user).await?;

    assert_eq!(serialized["type"], json!("playable"));
    assert!(serialized.get("songs").is_some(), "{serialized}");

    Ok(())
}

#[laravel::test]
async fn the_registry_serializes_removing_albums_from_the_favorites(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let albums = vec![
        create!(Album::factory() {}).await?,
        create!(Album::factory() {}).await?,
    ];
    let result = result();
    result.set(Outcome::Favorite {
        action: "remove_from_favorites",
        kind: FavoriteableType::Album,
        entities: FavoriteEntities::Albums(albums),
    });

    let serialized = serialized(&result, &user).await?;

    assert_eq!(serialized["type"], json!("album"));
    assert!(serialized.get("albums").is_some(), "{serialized}");

    Ok(())
}

#[laravel::test]
async fn the_registry_serializes_favoriting_artists(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artists = vec![create!(Artist::factory() {}).await?];
    let result = result();
    result.set(Outcome::Favorite {
        action: "add_to_favorites",
        kind: FavoriteableType::Artist,
        entities: FavoriteEntities::Artists(artists),
    });

    let serialized = serialized(&result, &user).await?;

    assert_eq!(serialized["type"], json!("artist"));
    assert!(serialized.get("artists").is_some(), "{serialized}");

    Ok(())
}

#[laravel::test]
async fn the_registry_serializes_favoriting_radio_stations(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let station = create!(RadioStation::factory() { user: &user }).await?;
    let context = context_of(&user).await;
    let viewer = context.viewer().await?;
    let stations = repositories::radio_stations::get_many(&[station.id.as_str()], false, &viewer).await?;
    let result = result();
    result.set(Outcome::Favorite {
        action: "add_to_favorites",
        kind: FavoriteableType::RadioStation,
        entities: FavoriteEntities::Stations(stations),
    });

    let serialized = serialized(&result, &user).await?;

    assert_eq!(serialized["type"], json!("radio-station"));
    assert!(serialized.get("stations").is_some(), "{serialized}");

    Ok(())
}

#[laravel::test]
async fn the_registry_serializes_adding_to_a_playlist(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = owned_songs(&user, 2).await?;
    let playlist = Playlist::factory().create().await?;
    let result = result();
    result.set(Outcome::PlaylistSongs {
        action: "add_to_playlist",
        songs,
        playlist,
    });

    let serialized = serialized(&result, &user).await?;

    assert!(serialized.get("songs").is_some(), "{serialized}");
    assert!(serialized.get("playlist").is_some(), "{serialized}");

    Ok(())
}

#[laravel::test]
async fn the_registry_serializes_removing_from_a_playlist(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let songs = owned_songs(&user, 1).await?;
    let playlist = Playlist::factory().create().await?;
    let result = result();
    result.set(Outcome::PlaylistSongs {
        action: "remove_from_playlist",
        songs,
        playlist,
    });

    let serialized = serialized(&result, &user).await?;

    assert!(serialized.get("songs").is_some(), "{serialized}");
    assert!(serialized.get("playlist").is_some(), "{serialized}");

    Ok(())
}

#[laravel::test]
async fn the_registry_serializes_creating_a_smart_playlist(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let playlist = Playlist::factory().create().await?;
    let result = result();
    result.set(Outcome::SmartPlaylist { playlist });

    let serialized = serialized(&result, &user).await?;

    assert!(serialized.get("playlist").is_some(), "{serialized}");

    Ok(())
}

#[laravel::test]
async fn the_registry_serializes_playing_a_radio_station(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let station = create!(RadioStation::factory() { user: &user }).await?;
    let context = context_of(&user).await;
    let viewer = context.viewer().await?;
    let station = repositories::radio_stations::get_many(&[station.id.as_str()], false, &viewer)
        .await?
        .into_iter()
        .next()
        .expect("the station");
    let result = result();
    result.set(Outcome::RadioStation { action: "play_radio_station", station });

    let serialized = serialized(&result, &user).await?;

    assert!(serialized.get("station").is_some(), "{serialized}");

    Ok(())
}

#[laravel::test]
async fn the_registry_serializes_adding_a_radio_station(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let station = create!(RadioStation::factory() { user: &user }).await?;
    let context = context_of(&user).await;
    let viewer = context.viewer().await?;
    let station = repositories::radio_stations::get_many(&[station.id.as_str()], false, &viewer)
        .await?
        .into_iter()
        .next()
        .expect("the station");
    let result = result();
    result.set(Outcome::RadioStation { action: "add_radio_station", station });

    let serialized = serialized(&result, &user).await?;

    assert!(serialized.get("station").is_some(), "{serialized}");

    Ok(())
}

#[laravel::test]
async fn the_registry_serializes_an_updated_album(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let album = create!(Album::factory() {}).await?;
    let result = result();
    result.set(Outcome::UpdateAlbum { album });

    let serialized = serialized(&result, &user).await?;

    assert!(serialized.get("album").is_some(), "{serialized}");

    Ok(())
}

#[laravel::test]
async fn the_registry_serializes_an_updated_artist(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() {}).await?;
    let result = result();
    result.set(Outcome::UpdateArtist { artist });

    let serialized = serialized(&result, &user).await?;

    assert!(serialized.get("artist").is_some(), "{serialized}");

    Ok(())
}

#[laravel::test]
async fn the_registry_serializes_the_shown_lyrics(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let result = result();
    result.set(Outcome::ShowLyrics { lyrics: "Is this the real life? Is this just fantasy?".to_owned() });

    let serialized = serialized(&result, &user).await?;

    assert_eq!(serialized["lyrics"], json!("Is this the real life? Is this just fantasy?"));

    Ok(())
}

#[laravel::test]
async fn the_registry_serializes_updated_lyrics_with_their_song(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = owned_songs(&user, 1).await?.into_iter().next().expect("a song");
    let result = result();
    result.set(Outcome::UpdateLyrics { lyrics: "Updated lyrics".to_owned(), song: Some(song) });

    let serialized = serialized(&result, &user).await?;

    assert!(serialized.get("song").is_some(), "{serialized}");
    assert_eq!(serialized["lyrics"], json!("Updated lyrics"));

    Ok(())
}

#[laravel::test]
async fn the_registry_serializes_updated_lyrics_without_a_song(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let result = result();
    result.set(Outcome::UpdateLyrics { lyrics: "Some lyrics".to_owned(), song: None });

    let serialized = serialized(&result, &user).await?;

    assert_eq!(serialized["lyrics"], json!("Some lyrics"));
    assert!(serialized["song"].is_null());

    Ok(())
}

#[laravel::test]
async fn the_registry_serializes_an_unknown_action_as_an_empty_list(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let result = result();

    let serialized = serialized(&result, &user).await?;

    assert_eq!(serialized, json!([]));

    Ok(())
}

/// `count` songs owned by the user, as rows in the user's context.
async fn owned_songs(user: &User, count: usize) -> laravel::Result<Vec<SongRow>> {
    let context = Arc::new(AiRequestContext::new(user.clone()));
    let viewer = context.viewer().await?;

    let mut songs = Vec::new();
    for _ in 0..count {
        let song = create!(Song::factory() { owner: user }).await?;
        songs.push(
            repositories::songs::find_one(song.id.as_str(), &viewer)
                .await?
                .expect("the created song"),
        );
    }

    Ok(songs)
}
