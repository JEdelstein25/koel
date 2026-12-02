//! Port of the update cases of tests/Feature/SongTest.php and KoelPlus/SongTest.php,
//! SongVisibilityTest and its KoelPlus variant, the update and visibility cases of
//! tests/Integration/Services/SongServiceTest.php and its KoelPlus variant, and
//! LibraryManagerTest's `pruneEmptyGenres`: `PUT api/songs`, `PUT api/songs/publicize` and
//! `PUT api/songs/privatize` (#218).

use std::sync::Arc;

use app::enums::Edition;
use app::models::{
    Album, Artist, Genre, JsonText, Playlist, PlaylistRole, PlaylistSong, PlaylistUser, Role, Song, User, UserPreferences,
};
use app::queries::Viewer;
use app::services::license::LicenseStatus;
use app::services::song_service::{self, SongUpdateData, SongUpdateResult};
use app::services::{library_manager, library_summary_service, token_manager};
use laravel::db;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

async fn user(role: Role) -> laravel::Result<User> {
    let user = User::factory().create().await?;
    user.sync_role(role).await?;
    Ok(user)
}

async fn put(app: &Application, uri: &str, user: &User, body: Value) -> laravel::Result<TestResponse> {
    Ok(app
        .put(uri)
        .token(token_manager::create_token(user, &["*"]).await?.plain_text_token)
        .header("accept", "application/json")
        .json(body)
        .await)
}

async fn reloaded(song: &Song) -> laravel::Result<Song> {
    Song::find_or_fail(song.id.clone()).await
}

async fn album_of(song: &Song) -> laravel::Result<Album> {
    Album::find_or_fail(song.album_id.clone().expect("an album")).await
}

async fn artist_of(song: &Song) -> laravel::Result<Artist> {
    Artist::find_or_fail(song.artist_id.clone().expect("an artist")).await
}

async fn album_artist_of(song: &Song) -> laravel::Result<Artist> {
    Artist::find_or_fail(album_of(song).await?.artist_id.expect("an album artist")).await
}

async fn genre_of(song: &Song) -> laravel::Result<String> {
    let mut names: Vec<String> = song.genres().get().await?.into_iter().map(|genre| genre.name).collect();
    names.sort();
    Ok(names.join(", "))
}

async fn owned_song(owner: &User, public: bool) -> laravel::Result<Song> {
    create!(Song::factory() { owner_id: owner.id, is_public: public }).await
}

/// `SongService::updateSongs` as the user (Community unless `edition` says otherwise).
async fn update(songs: &[&Song], data: SongUpdateData, viewer: &User, edition: Edition) -> laravel::Result<SongUpdateResult> {
    let ids: Vec<db::Value<'static>> = songs.iter().map(|song| db::Value::Text(Some(song.id.to_string().into()))).collect();
    song_service::update_songs(&ids, data, &Viewer::new(viewer, edition).await?).await
}

/// A song on an album of Various Artists, by an artist of its own, owned by `user`.
async fn compilation_song(user: &User) -> laravel::Result<(Song, Album)> {
    let various = Artist::get_or_create(user.id, Artist::VARIOUS_NAME, Edition::Community).await?;
    let artist = Artist::get_or_create(user.id, "Dark Tranquillity", Edition::Community).await?;
    let album = Album::get_or_create(&various, "A Tribute To The Four Horsemen").await?;
    let song = create!(Song::factory() {
        owner_id: user.id,
        artist_id: Some(artist.id.clone()),
        artist_name: Some(artist.name()),
        album_id: Some(album.id.clone()),
        album_name: Some(album.name()),
        track: Some(1),
    })
    .await?;

    Ok((song, album))
}

// ---- SongTest

#[laravel::test]
async fn single_update_all_info_no_compilation(app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;

    put(&app, "/api/songs", &user(Role::Admin).await?, json!({
        "songs": [song.id],
        "data": {
            "title": "Foo Bar",
            "artist_name": "John Cena",
            "album_name": "One by One",
            "lyrics": "Lorem ipsum dolor sic amet.",
            "track": 1,
            "disc": 2,
        },
    }))
    .await?
    .assert_ok();

    let song = reloaded(&song).await?;
    assert_eq!(artist_of(&song).await?.name(), "John Cena");
    assert_eq!(album_of(&song).await?.name(), "One by One");
    assert_eq!(
        (song.title(), song.raw_lyrics.as_str(), song.track, song.disc),
        ("Foo Bar".to_owned(), "Lorem ipsum dolor sic amet.", Some(1), 2)
    );
    Ok(())
}

#[laravel::test]
async fn single_update_some_info_no_compilation(app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    let original_artist = song.artist_id.clone();

    put(&app, "/api/songs", &user(Role::Admin).await?, json!({
        "songs": [song.id],
        "data": {
            "title": "",
            "artist_name": "",
            "album_name": "One by One",
            "lyrics": "Lorem ipsum dolor sic amet.",
            "track": 1,
        },
    }))
    .await?
    .assert_ok();

    // The artist stays; a new album of that artist holds the song.
    let updated = reloaded(&song).await?;
    assert_eq!(updated.artist_id, original_artist);
    assert_eq!(updated.title(), song.title());
    assert_eq!(album_of(&updated).await?.name(), "One by One");
    Ok(())
}

#[laravel::test]
async fn multiple_update_no_compilation(app: Application) -> laravel::Result<()> {
    let first = Song::factory().create().await?;
    let second = Song::factory().create().await?;

    let response = put(&app, "/api/songs", &user(Role::Admin).await?, json!({
        "songs": [first.id, second.id],
        "data": {
            "title": null,
            "artist_name": "John Cena",
            "album_name": "One by One",
            "lyrics": null,
            "track": 9999,
        },
    }))
    .await?;
    response.assert_ok();

    let (updated_first, updated_second) = (reloaded(&first).await?, reloaded(&second).await?);
    assert_eq!(album_of(&updated_first).await?.name(), "One by One");
    assert_eq!(updated_first.album_id, updated_second.album_id);
    assert_eq!(artist_of(&updated_first).await?.name(), "John Cena");
    assert_eq!(updated_first.artist_id, updated_second.artist_id);
    // Titles and lyrics weren't sent, so they stay.
    assert_eq!((updated_first.title(), updated_second.title()), (first.title(), second.title()));
    assert_eq!(updated_first.raw_lyrics, first.lyrics());
    assert_eq!((updated_first.track, updated_second.track), (Some(9999), Some(9999)));
    // PHP's `(int)` of a missing disc and year is 0, which several songs then take.
    assert_eq!((updated_first.disc, updated_first.year), (0, Some(0)));

    // The response: the songs, their album, the new artist, and the albums and artists left empty.
    let body = response.json();
    assert_eq!(body["songs"].as_array().unwrap().len(), 2);
    assert_eq!(body["albums"][0]["name"], "One by One");
    assert_eq!(body["artists"][0]["name"], "John Cena");
    let mut removed: Vec<String> = serde_json::from_value(body["removed"]["album_ids"].clone()).unwrap();
    removed.sort();
    let mut expected = vec![first.album_id.clone().unwrap().to_string(), second.album_id.clone().unwrap().to_string()];
    expected.sort();
    assert_eq!(removed, expected);
    Ok(())
}

#[laravel::test]
async fn multiple_update_creating_new_albums_and_artists(app: Application) -> laravel::Result<()> {
    let originals = [Song::factory().create().await?, Song::factory().create().await?];
    let album_names = [album_of(&originals[0]).await?.name(), album_of(&originals[1]).await?.name()];

    put(&app, "/api/songs", &user(Role::Admin).await?, json!({
        "songs": [originals[0].id, originals[1].id],
        "data": {
            "title": "Foo Bar",
            "artist_name": "John Cena",
            "album_name": "",
            "lyrics": "Lorem ipsum dolor sic amet.",
            "track": 1,
        },
    }))
    .await?
    .assert_ok();

    // The album names stay, but on new albums of the new artist.
    for (original, album_name) in originals.iter().zip(album_names) {
        let song = reloaded(original).await?;
        assert_eq!(album_of(&song).await?.name(), album_name);
        assert_ne!(song.album_id, original.album_id);
        assert_eq!(artist_of(&song).await?.name(), "John Cena");
    }
    Ok(())
}

#[laravel::test]
async fn single_update_all_info_with_compilation(app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;

    put(&app, "/api/songs", &user(Role::Admin).await?, json!({
        "songs": [song.id],
        "data": {
            "title": "Foo Bar",
            "artist_name": "John Cena",
            "album_name": "One by One",
            "album_artist_name": "John Lennon",
            "lyrics": "Lorem ipsum dolor sic amet.",
            "track": 1,
            "disc": 2,
        },
    }))
    .await?
    .assert_ok();

    let song = reloaded(&song).await?;
    assert_eq!(artist_of(&song).await?.name(), "John Cena");
    assert_eq!(album_of(&song).await?.name(), "One by One");
    assert_eq!(album_artist_of(&song).await?.name(), "John Lennon");
    assert_eq!((song.track, song.disc), (Some(1), 2));
    Ok(())
}

#[laravel::test]
async fn clearing_the_album_artist_turns_a_compilation_song_into_a_normal_one(app: Application) -> laravel::Result<()> {
    let admin = user(Role::Admin).await?;
    let (song, _) = compilation_song(&admin).await?;

    put(&app, "/api/songs", &admin, json!({ "songs": [song.id], "data": { "album_artist_name": "" } }))
        .await?
        .assert_ok();

    let song = reloaded(&song).await?;
    assert_eq!(album_artist_of(&song).await?.id, artist_of(&song).await?.id);
    Ok(())
}

#[laravel::test]
async fn leaving_out_the_album_artist_keeps_a_compilation_song_as_is(app: Application) -> laravel::Result<()> {
    let admin = user(Role::Admin).await?;
    let (song, album) = compilation_song(&admin).await?;

    put(&app, "/api/songs", &admin, json!({ "songs": [song.id], "data": { "track": 5 } }))
        .await?
        .assert_ok();

    let song = reloaded(&song).await?;
    assert!(album_artist_of(&song).await?.is_various());
    assert_eq!(song.album_id, Some(album.id));
    Ok(())
}

#[laravel::test]
async fn update_single_song_with_empty_track_and_disc(app: Application) -> laravel::Result<()> {
    let song = create!(Song::factory() { track: Some(12), disc: 2 }).await?;

    put(&app, "/api/songs", &user(Role::Admin).await?, json!({
        "songs": [song.id],
        "data": { "track": null, "disc": null },
    }))
    .await?
    .assert_ok();

    let song = reloaded(&song).await?;
    assert_eq!((song.track, song.disc), (Some(0), 1));
    Ok(())
}

#[laravel::test]
async fn validation_and_authorization_as_php_answers(app: Application) -> laravel::Result<()> {
    let admin = user(Role::Admin).await?;
    let song = Song::factory().create().await?;
    let episode = Song::factory().as_episode().create().await?;

    put(&app, "/api/songs", &admin, json!({ "songs": [song.id] }))
        .await?
        .assert_unprocessable()
        .assert_json(json!({
            "message": "The data field is required.",
            "errors": { "data": ["The data field is required."] },
        }));
    put(&app, "/api/songs", &admin, json!({ "data": "x", "songs": [episode.id] }))
        .await?
        .assert_unprocessable()
        .assert_json(json!({
            "message": "The data must be an array. (and 1 more error)",
            "errors": {
                "data": ["The data must be an array."],
                "songs": ["The selected songs is invalid."],
            },
        }));
    // Community: only those who manage songs edit them.
    put(&app, "/api/songs", &user(Role::User).await?, json!({ "songs": [song.id], "data": { "title": "x" } }))
        .await?
        .assert_forbidden();
    assert_eq!(reloaded(&song).await?.raw_title, song.raw_title);
    Ok(())
}

// ---- KoelPlus/SongTest

#[laravel::test]
async fn edit_songs_policy(app: Application) -> laravel::Result<()> {
    plus(&app);
    let current = user(Role::User).await?;
    let another = user(Role::User).await?;
    let external = [owned_song(&another, false).await?, owned_song(&another, false).await?];
    let own = [owned_song(&current, true).await?, owned_song(&current, true).await?];
    let body = |songs: &[&Song]| json!({ "songs": songs.iter().map(|song| song.id.to_string()).collect::<Vec<_>>(), "data": { "title": "New Title" } });

    // Not ours, and not even when some are.
    put(&app, "/api/songs", &current, body(&[&external[0], &external[1]])).await?.assert_forbidden();
    put(&app, "/api/songs", &current, body(&[&external[0], &own[0]])).await?.assert_forbidden();
    assert_eq!(reloaded(&own[0]).await?.raw_title, own[0].raw_title);

    put(&app, "/api/songs", &current, body(&[&own[0], &own[1]])).await?.assert_ok();
    assert_eq!(reloaded(&own[1]).await?.title(), "New Title");
    Ok(())
}

#[laravel::test]
async fn cannot_edit_public_songs_owned_by_others(app: Application) -> laravel::Result<()> {
    plus(&app);
    let public_song = create!(Song::factory() {
        owner_id: user(Role::User).await?.id,
        is_public: true,
        raw_title: "Original",
    })
    .await?;

    // An admin too: SongPolicy has no admin `before` hook.
    for editor in [user(Role::User).await?, user(Role::Admin).await?] {
        put(&app, "/api/songs", &editor, json!({ "songs": [public_song.id], "data": { "title": "New Title" } }))
            .await?
            .assert_forbidden();
    }
    assert_eq!(reloaded(&public_song).await?.title(), "Original");
    Ok(())
}

// ---- SongVisibilityTest and KoelPlus/SongVisibilityTest

#[laravel::test]
async fn changing_visibility_is_forbidden_in_community_edition(app: Application) -> laravel::Result<()> {
    let owner = user(Role::Admin).await?;
    let songs = [owned_song(&owner, true).await?, owned_song(&owner, false).await?];
    let body = json!({ "songs": [songs[0].id, songs[1].id] });

    put(&app, "/api/songs/publicize", &owner, body.clone()).await?.assert_not_found();
    put(&app, "/api/songs/privatize", &owner, body).await?.assert_not_found();
    Ok(())
}

#[laravel::test]
async fn making_songs_public(app: Application) -> laravel::Result<()> {
    plus(&app);
    let current = user(Role::User).await?;
    let another = user(Role::User).await?;
    let external = [owned_song(&another, false).await?, owned_song(&another, false).await?];

    put(&app, "/api/songs/publicize", &current, json!({ "songs": [external[0].id, external[1].id] }))
        .await?
        .assert_forbidden();
    assert!(!reloaded(&external[0]).await?.is_public);

    let own = [owned_song(&current, false).await?, owned_song(&current, false).await?];
    put(&app, "/api/songs/publicize", &current, json!({ "songs": [own[0].id, own[1].id] }))
        .await?
        .assert_no_content();
    for song in &own {
        assert!(reloaded(song).await?.is_public);
    }
    Ok(())
}

#[laravel::test]
async fn making_songs_private(app: Application) -> laravel::Result<()> {
    plus(&app);
    let current = user(Role::User).await?;
    let another = user(Role::User).await?;
    let external = [owned_song(&another, true).await?, owned_song(&another, true).await?];

    put(&app, "/api/songs/privatize", &current, json!({ "songs": [external[0].id, external[1].id] }))
        .await?
        .assert_forbidden();
    assert!(reloaded(&external[0]).await?.is_public);

    let own = [owned_song(&current, true).await?, owned_song(&current, true).await?];
    let response = put(&app, "/api/songs/privatize", &current, json!({ "songs": [own[0].id, own[1].id] })).await?;
    response.assert_ok();
    let mut privatized: Vec<String> = serde_json::from_value(response.json()).unwrap();
    privatized.sort();
    let mut expected = vec![own[0].id.to_string(), own[1].id.to_string()];
    expected.sort();
    assert_eq!(privatized, expected);
    for song in &own {
        assert!(!reloaded(song).await?.is_public);
    }
    Ok(())
}

/// A playlist of `owner` holding `song`, with a collaborator.
async fn collaborative_playlist_with(owner: &User, song: &Song) -> laravel::Result<Playlist> {
    let playlist = create!(Playlist { name: "Shared", description: "", rules: JsonText(None), .. }).await?;
    create!(PlaylistUser { user_id: owner.id, playlist: &playlist, role: PlaylistRole::Owner, .. }).await?;
    let collaborator = user(Role::User).await?;
    create!(PlaylistUser { user_id: collaborator.id, playlist: &playlist, role: PlaylistRole::Collaborator, .. })
        .await?;
    create!(PlaylistSong { playlist: &playlist, song_id: &song.id, user_id: owner.id, .. }).await?;
    Ok(playlist)
}

#[laravel::test]
async fn keep_only_songs_in_collaborative_playlists_public(app: Application) -> laravel::Result<()> {
    plus(&app);
    let owner = user(Role::User).await?;
    let solo = owned_song(&owner, true).await?;
    let shared = owned_song(&owner, true).await?;
    // A playlist without a collaborator doesn't keep its songs public.
    let solo_playlist = create!(Playlist { name: "Solo", description: "", rules: JsonText(None), .. }).await?;
    create!(PlaylistUser { user_id: owner.id, playlist: &solo_playlist, role: PlaylistRole::Owner, .. }).await?;
    create!(PlaylistSong { playlist: &solo_playlist, song_id: &solo.id, user_id: owner.id, .. }).await?;
    collaborative_playlist_with(&owner, &shared).await?;

    put(&app, "/api/songs/privatize", &owner, json!({ "songs": [solo.id, shared.id] }))
        .await?
        .assert_ok()
        .assert_json(json!([solo.id]));

    assert!(!reloaded(&solo).await?.is_public);
    assert!(reloaded(&shared).await?.is_public);
    Ok(())
}

#[laravel::test]
async fn changing_visibility_refreshes_the_song_count_of_other_users(app: Application) -> laravel::Result<()> {
    plus(&app);
    let owner = user(Role::User).await?;
    let preferences = UserPreferences::default().set("include_public_media", json!(true))?;
    let viewer = create!(User::factory() { preferences: preferences.to_column()?, organization_id: owner.organization_id.clone() }).await?;
    viewer.sync_role(Role::User).await?;
    let songs = [owned_song(&owner, false).await?, owned_song(&owner, false).await?];
    let count = async || library_summary_service::get_song_count(&Viewer::new(&viewer, Edition::Plus).await?).await;
    let body = json!({ "songs": [songs[0].id, songs[1].id] });

    assert_eq!(count().await?, 0);
    put(&app, "/api/songs/publicize", &owner, body.clone()).await?.assert_no_content();
    assert_eq!(count().await?, 2);
    put(&app, "/api/songs/privatize", &owner, body).await?.assert_ok();
    assert_eq!(count().await?, 0);
    Ok(())
}

// ---- SongServiceTest

#[laravel::test]
async fn update_single_song(_app: Application) -> laravel::Result<()> {
    let viewer = user(Role::User).await?;
    let song = Song::factory().create().await?;
    let data = SongUpdateData {
        album_artist_name: Some("Queen".into()),
        disc: Some(1),
        lyrics: Some("Is this the real life?".into()),
        ..SongUpdateData::default()
    };

    let result = update(&[&song], data, &viewer, Edition::Community).await?;

    assert_eq!(result.updated_songs.len(), 1);
    let updated = &result.updated_songs[0].model;
    assert_eq!((updated.disc, updated.track), (1, Some(0)));
    assert_eq!(updated.lyrics(), "Is this the real life?");
    assert_eq!(genre_of(updated).await?, "");
    assert_eq!(album_artist_of(updated).await?.name(), "Queen");
    // The album artist changed, so the old album is gone.
    assert_eq!(result.removed_album_ids, [song.album_id.unwrap().to_string()]);
    Ok(())
}

#[laravel::test]
async fn update_single_song_with_album_changed(_app: Application) -> laravel::Result<()> {
    let viewer = user(Role::User).await?;
    let song = Song::factory().create().await?;
    let data = SongUpdateData { album_name: Some("New Album".into()), ..SongUpdateData::default() };

    let result = update(&[&song], data, &viewer, Edition::Community).await?;

    let updated = &result.updated_songs[0].model;
    assert_eq!(updated.artist_id, song.artist_id);
    assert_ne!(updated.album_id, song.album_id);
    assert_eq!(album_of(updated).await?.name(), "New Album");
    assert_eq!(updated.album_name.as_deref(), Some("New Album"));
    assert_eq!(result.removed_album_ids, [song.album_id.unwrap().to_string()]);
    Ok(())
}

#[laravel::test]
async fn update_song_with_artist_changed(_app: Application) -> laravel::Result<()> {
    let viewer = user(Role::User).await?;
    // The song's artist is its album's, so a new artist leaves both empty.
    let artist = Artist::factory().create().await?;
    let album = create!(Album::factory() { artist: &artist }).await?;
    let song = create!(Song::factory() { album: &album, artist_id: Some(artist.id.clone()) }).await?;
    let data = SongUpdateData { artist_name: Some("New Artist".into()), ..SongUpdateData::default() };

    let result = update(&[&song], data, &viewer, Edition::Community).await?;

    let updated = &result.updated_songs[0].model;
    let new_artist = artist_of(updated).await?;
    assert_ne!(new_artist.id, artist.id);
    assert_eq!((new_artist.name(), updated.artist_name.clone()), ("New Artist".to_owned(), Some("New Artist".to_owned())));
    // A new album of the same name, by the new artist.
    let new_album = album_of(updated).await?;
    assert_ne!(new_album.id, album.id);
    assert_eq!((new_album.name(), new_album.artist_id.clone()), (album.name(), Some(new_artist.id)));
    assert_eq!(result.removed_album_ids, [album.id.to_string()]);
    assert_eq!(result.removed_artist_ids, [artist.id.to_string()]);
    assert!(Album::find(album.id).await?.is_none() && Artist::find(artist.id).await?.is_none());
    Ok(())
}

#[laravel::test]
async fn update_song_removes_its_emptied_genre_and_keeps_one_still_used(_app: Application) -> laravel::Result<()> {
    let viewer = user(Role::User).await?;
    let rock = create!(Genre { name: "Rock", .. }).await?;
    let jazz = create!(Genre { name: "Jazz", .. }).await?;
    let song = Song::factory().create().await?;
    song.sync_genres("Rock, Jazz").await?;
    Song::factory().create().await?.sync_genres("Jazz").await?;
    let clear = || SongUpdateData { genre: Some(String::new()), ..SongUpdateData::default() };

    let result = update(&[&song], clear(), &viewer, Edition::Community).await?;

    assert_eq!(result.removed_genre_ids, [rock.public_id]);
    assert!(Genre::find(rock.id).await?.is_none());
    assert!(Genre::find(jazz.id).await?.is_some());
    assert_eq!(genre_of(&song).await?, "");
    Ok(())
}

#[laravel::test]
async fn update_multiple_songs_track_provided(_app: Application) -> laravel::Result<()> {
    let viewer = user(Role::User).await?;
    let first = create!(Song::factory() { track: Some(1) }).await?;
    let second = create!(Song::factory() { track: Some(2) }).await?;
    let data = SongUpdateData {
        artist_name: Some("Queen".into()),
        album_artist_name: Some("New Album Artist".into()),
        track: Some(5),
        disc: Some(2),
        genre: Some("Pop".into()),
        year: Some(2023),
        lyrics: Some("Is this the real life?".into()),
        ..SongUpdateData::default()
    };

    let result = update(&[&first, &second], data, &viewer, Edition::Community).await?;

    assert_eq!(result.updated_songs.len(), 2);
    for row in &result.updated_songs {
        let song = &row.model;
        assert_eq!((song.disc, song.track, song.year), (2, Some(5), Some(2023)));
        assert_eq!(song.lyrics(), "Is this the real life?");
        assert_eq!(genre_of(song).await?, "Pop");
        assert_eq!(album_artist_of(song).await?.name(), "New Album Artist");
        assert_eq!(song.artist_name.as_deref(), Some("Queen"));
    }
    Ok(())
}

#[laravel::test]
async fn update_multiple_tracks_without_providing_track(_app: Application) -> laravel::Result<()> {
    let viewer = user(Role::User).await?;
    let first = create!(Song::factory() { track: Some(1), disc: 1 }).await?;
    let second = create!(Song::factory() { track: Some(2), disc: 1 }).await?;
    let data = SongUpdateData {
        artist_name: Some("Queen".into()),
        genre: Some("Rock".into()),
        lyrics: Some("Is this the real life?".into()),
        ..SongUpdateData::default()
    };

    let result = update(&[&first, &second], data, &viewer, Edition::Community).await?;

    let mut tracks = Vec::new();
    for row in &result.updated_songs {
        let song = &row.model;
        assert_eq!(song.disc, 1);
        assert_eq!(song.lyrics(), "Is this the real life?");
        assert_eq!(genre_of(song).await?, "Rock");
        assert_eq!(artist_of(song).await?.name(), "Queen");
        tracks.push((song.id.to_string(), song.track));
    }
    tracks.sort();
    let mut expected = vec![(first.id.to_string(), Some(1)), (second.id.to_string(), Some(2))];
    expected.sort();
    assert_eq!(tracks, expected);
    Ok(())
}

#[laravel::test]
async fn updating_the_track_number_clears_the_vinyl_track_label_and_other_fields_keep_it(
    _app: Application,
) -> laravel::Result<()> {
    let viewer = user(Role::User).await?;
    let renumbered = create!(Song::factory() { track: Some(2), track_label: Some("A2".to_owned()) }).await?;
    let kept = create!(Song::factory() { track: Some(2), track_label: Some("A2".to_owned()) }).await?;

    update(&[&renumbered], SongUpdateData { track: Some(5), ..SongUpdateData::default() }, &viewer, Edition::Community).await?;
    update(
        &[&kept],
        SongUpdateData { track: Some(2), year: Some(1999), ..SongUpdateData::default() },
        &viewer,
        Edition::Community,
    )
    .await?;

    let renumbered = reloaded(&renumbered).await?;
    assert_eq!((renumbered.track, renumbered.track_label), (Some(5), None));
    assert_eq!(reloaded(&kept).await?.track_label.as_deref(), Some("A2"));
    Ok(())
}

#[laravel::test]
async fn update_compilation_songs_keep_or_override_their_album_artist(_app: Application) -> laravel::Result<()> {
    let owner = user(Role::User).await?;
    let (track_only, album) = compilation_song(&owner).await?;
    let (artist_changed, _) = compilation_song(&owner).await?;
    let (overridden, _) = compilation_song(&owner).await?;

    // Without an album artist (as the UI sends it), the song stays on the compilation.
    let result = update(&[&track_only], SongUpdateData { track: Some(5), ..SongUpdateData::default() }, &owner, Edition::Community).await?;
    let song = &result.updated_songs[0].model;
    assert_eq!((song.album_id.clone(), song.track), (Some(album.id.clone()), Some(5)));
    assert!(album_artist_of(song).await?.is_various());

    let result = update(
        &[&artist_changed],
        SongUpdateData { artist_name: Some("Sonata Arctica".into()), ..SongUpdateData::default() },
        &owner,
        Edition::Community,
    )
    .await?;
    let song = &result.updated_songs[0].model;
    assert_eq!(artist_of(song).await?.name(), "Sonata Arctica");
    assert_eq!(song.album_id, Some(album.id.clone()));

    // Several at once, too.
    let result = update(
        &[&track_only, &artist_changed],
        SongUpdateData { genre: Some("Metal".into()), ..SongUpdateData::default() },
        &owner,
        Edition::Community,
    )
    .await?;
    for row in &result.updated_songs {
        assert_eq!(row.model.album_id, Some(album.id.clone()));
        assert_eq!(genre_of(&row.model).await?, "Metal");
    }

    // An explicit album artist moves the song off the compilation.
    let result = update(
        &[&overridden],
        SongUpdateData { album_artist_name: Some("Dark Tranquillity".into()), ..SongUpdateData::default() },
        &owner,
        Edition::Community,
    )
    .await?;
    let song = &result.updated_songs[0].model;
    assert_eq!(album_artist_of(song).await?.name(), "Dark Tranquillity");
    assert_ne!(song.album_id, Some(album.id));
    Ok(())
}

#[laravel::test]
async fn updating_genre_refreshes_the_genre_summaries(_app: Application) -> laravel::Result<()> {
    let viewer = user(Role::User).await?;
    let song = Song::factory().create().await?;
    let community = Viewer::new(&viewer, Edition::Community).await?;
    let before = library_summary_service::get_library_changed_at().await?;

    let names = |summaries: Vec<app::values::GenreSummary>| summaries.into_iter().map(|summary| summary.name).collect::<Vec<_>>();
    assert_eq!(names(library_summary_service::get_genre_summaries(&community).await?), [Genre::NO_GENRE_NAME]);

    update(&[&song], SongUpdateData { genre: Some("Rock".into()), ..SongUpdateData::default() }, &viewer, Edition::Community).await?;

    assert_eq!(names(library_summary_service::get_genre_summaries(&community).await?), ["Rock"]);
    assert_ne!(library_summary_service::get_library_changed_at().await?, before);
    Ok(())
}

#[laravel::test]
async fn plus_artists_are_resolved_per_owner(_app: Application) -> laravel::Result<()> {
    let alice = user(Role::User).await?;
    let bob = user(Role::User).await?;
    let bobs_artist = Artist::get_or_create(bob.id, "Shared Name", Edition::Plus).await?;
    let song = owned_song(&alice, false).await?;
    let alices_artist = artist_of(&song).await?;

    let result = update(
        &[&song],
        SongUpdateData { artist_name: Some("Shared Name".into()), ..SongUpdateData::default() },
        &alice,
        Edition::Plus,
    )
    .await?;

    // Plus keeps artists per owner: the song's artist owner gets one of their own.
    let artist = artist_of(&result.updated_songs[0].model).await?;
    assert_ne!(artist.id, bobs_artist.id);
    assert_eq!((artist.name(), artist.user_id), ("Shared Name".to_owned(), alices_artist.user_id));
    Ok(())
}

// ---- KoelPlus/SongServiceTest

#[laravel::test]
async fn return_the_ids_of_songs_made_private_as_a_list(app: Application) -> laravel::Result<()> {
    plus(&app);
    let owner = user(Role::User).await?;
    let shared = owned_song(&owner, true).await?;
    let solo = owned_song(&owner, true).await?;
    collaborative_playlist_with(&owner, &shared).await?;

    let privatized = song_service::mark_songs_as_private(&[shared, solo.clone()]).await?;

    assert_eq!(privatized, [solo.id.to_string()]);
    Ok(())
}

// ---- LibraryManagerTest

#[laravel::test]
async fn prune_empty_genres_returns_the_removed_genres(_app: Application) -> laravel::Result<()> {
    let empty = Genre::factory().create().await?;
    let used = Genre::factory().create().await?;
    Song::factory().create().await?.sync_genres(&used.name).await?;

    let removed = library_manager::prune_empty_genres().await?;

    assert_eq!(removed.iter().map(|genre| genre.id).collect::<Vec<_>>(), [empty.id]);
    assert!(Genre::find(empty.id).await?.is_none());
    assert!(Genre::find(used.id).await?.is_some());
    Ok(())
}
