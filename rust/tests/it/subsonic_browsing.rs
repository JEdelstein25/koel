//! Subsonic library browsing: ports of tests/Feature/Subsonic/GetArtistsTest, GetIndexesTest,
//! GetMusicDirectoryTest, GetArtistTest, GetAlbumTest, GetSongTest, GetGenresTest,
//! MusicBrainzIdTest, tests/Feature/KoelPlus/Subsonic/GetArtistsTest and QueryCountTest's
//! listSubsonicArtists.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use app::enums::Edition;
use app::models::{Album, Artist, Favorite, FavoriteableType, Genre, Interaction, Song, User, UserPreferences};
use app::services::license::LicenseStatus;
use laravel::db;
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::SignedDuration;
use laravel::time::civil::DateTime;
use serde_json::{Value, json};

const RECORDING_MBID: &str = "e3c3d3ee-3333-4ccc-8ddd-2f2f2f2f2f2f";
const RELEASE_MBID: &str = "d2b2c2dd-2222-4bbb-8ccc-1e1e1e1e1e1e";
const ARTIST_MBID: &str = "c1a1b1cc-1111-4aaa-8bbb-0d0d0d0d0d0d";

async fn get(app: &Application, endpoint: &str, user: &User, query: &str) -> laravel::Result<Value> {
    let key = user.subsonic_api_key.as_deref().expect("new users get a key");
    let response = app
        .get(format!("/rest/{endpoint}.view?apiKey={key}&f=json&{query}"))
        .await;
    response.assert_ok();

    let body: Value = response.json();
    Ok(body["subsonic-response"].clone())
}

fn assert_ok(response: &Value) {
    assert_eq!(response["status"], "ok", "{response}");
}

fn assert_error(response: &Value, code: i64) {
    assert_eq!(response["status"], "failed", "{response}");
    assert_eq!(response["error"]["code"], code, "{response}");
}

/// The artists of every index.
fn listed_artists(indexes: &Value) -> Vec<Value> {
    indexes["index"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|index| index["artist"].as_array().cloned().unwrap_or_default())
        .collect()
}

fn listed(indexes: &Value, artist: &Artist) -> Value {
    listed_artists(indexes)
        .into_iter()
        .find(|listed| listed["id"] == artist.id.to_string())
        .expect("the artist is listed")
}

fn letter<'a>(indexes: &'a Value, name: &str) -> &'a Value {
    indexes["index"]
        .as_array()
        .unwrap()
        .iter()
        .find(|index| index["name"] == name)
        .unwrap_or_else(|| panic!("no index {name}"))
}

fn assert_keys(object: &Value, keys: &[&str]) {
    for key in keys {
        assert!(object.get(key).is_some(), "{key} missing from {object}");
    }
}

/// `ArtistResource::JSON_STRUCTURE`, `AlbumResource::JSON_STRUCTURE`, `SongResource::JSON_STRUCTURE`
/// and `AlbumChildResource::JSON_STRUCTURE`.
const ARTIST_KEYS: [&str; 3] = ["id", "name", "albumCount"];
const ALBUM_KEYS: [&str; 7] = ["id", "name", "artist", "artistId", "songCount", "duration", "created"];
const SONG_KEYS: [&str; 10] = [
    "id", "parent", "isDir", "title", "duration", "created", "albumId", "artistId", "type", "isVideo",
];
const ALBUM_CHILD_KEYS: [&str; 7] = ["id", "parent", "isDir", "title", "artist", "artistId", "created"];

async fn artist_of(user: &User, name: &str) -> laravel::Result<Artist> {
    create!(Artist::factory() { user: user, raw_name: name }).await
}

async fn album_of(user: &User, artist: &Artist, name: &str) -> laravel::Result<Album> {
    create!(Album::factory() { user: user, artist: artist, raw_name: name }).await
}

/// An artist with an album of their own and two songs on a Various Artists compilation.
async fn artist_on_a_compilation(songs_on_it: usize) -> laravel::Result<Artist> {
    let artist = create!(Artist::factory() { raw_name: "Tool" }).await?;
    create!(Album::factory() { artist: &artist }).await?;
    let various = create!(Artist::factory() { raw_name: Artist::VARIOUS_NAME }).await?;
    let compilation = create!(Album::factory() { artist: &various }).await?;
    for _ in 0..songs_on_it {
        create!(Song::factory() { album: &compilation, artist: &artist }).await?;
    }

    Ok(artist)
}

async fn user_of(artist: &Artist) -> laravel::Result<User> {
    Ok(User::find(artist.user_id.expect("an owner")).await?.expect("the owner exists"))
}

/// Now, to the second, minus `hours`.
fn hours_ago(hours: i64) -> laravel::Result<DateTime> {
    let time = laravel::now().checked_sub(SignedDuration::from_hours(hours))?.datetime();
    Ok(time.with().subsec_nanosecond(0).build()?)
}

fn iso8601(time: DateTime) -> String {
    time.strftime("%Y-%m-%dT%H:%M:%S+00:00").to_string()
}

fn plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

async fn viewer_of_public_media() -> laravel::Result<User> {
    let preferences = UserPreferences::default().set("include_public_media", json!(true))?;
    create!(User::factory() { preferences: preferences.to_column()? }).await
}

// GetArtistsTest

#[laravel::test]
async fn get_artists_buckets_artists_by_letter_and_strips_articles(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    for name in ["Abba", "The Beatles", "100 gecs"] {
        let artist = artist_of(&user, name).await?;
        album_of(&user, &artist, "Album").await?;
    }

    let response = get(&app, "getArtists", &user, "").await?;

    assert_ok(&response);
    let artists = &response["artists"];
    assert_eq!(artists["ignoredArticles"], "The El La Los Las Le Les");
    assert_eq!(letter(artists, "A")["artist"][0]["name"], "Abba");
    assert_eq!(letter(artists, "B")["artist"][0]["name"], "The Beatles");
    assert_eq!(letter(artists, "#")["artist"][0]["name"], "100 gecs");
    let names: Vec<&Value> = artists["index"].as_array().unwrap().iter().map(|index| &index["name"]).collect();
    assert_eq!(names, ["#", "A", "B"]);
    Ok(())
}

#[laravel::test]
async fn get_artists_album_count_includes_compilations_the_artist_appears_on(app: Application) -> laravel::Result<()> {
    let artist = artist_on_a_compilation(2).await?;

    let response = get(&app, "getArtists", &user_of(&artist).await?, "").await?;

    assert_eq!(listed(&response["artists"], &artist)["albumCount"], 2);
    Ok(())
}

#[laravel::test]
async fn get_artists_cover_art_falls_back_to_album_covers(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let with_album_cover = create!(Artist::factory() { user: &user, image: "" }).await?;
    let without_any_cover = create!(Artist::factory() { user: &user, image: "" }).await?;
    create!(Album::factory() { user: &user, artist: &with_album_cover }).await?;
    create!(Album::factory() { user: &user, artist: &without_any_cover, cover: "" }).await?;

    let response = get(&app, "getArtists", &user, "").await?;

    assert_eq!(
        listed(&response["artists"], &with_album_cover)["coverArt"],
        with_album_cover.id.to_string()
    );
    assert!(listed(&response["artists"], &without_any_cover).get("coverArt").is_none());
    Ok(())
}

// KoelPlus/Subsonic/GetArtistsTest

#[laravel::test]
async fn plus_get_artists_album_count_leaves_out_albums_the_viewer_cannot_open(app: Application) -> laravel::Result<()> {
    plus(&app);

    for private_album_is_compilation in [false, true] {
        let owner = User::factory().create().await?;
        let artist = create!(Artist::factory() { user: &owner }).await?;
        let shared = create!(Album::factory() { user: &owner, artist: &artist }).await?;
        create!(Song::factory() { album: &shared, artist: &artist, owner_id: owner.id, is_public: true }).await?;

        let album_artist = if private_album_is_compilation {
            create!(Artist::factory() { user: &owner, raw_name: Artist::VARIOUS_NAME }).await?
        } else {
            artist.clone()
        };
        let private = create!(Album::factory() { user: &owner, artist: &album_artist }).await?;
        create!(Song::factory() { album: &private, artist: &artist, owner_id: owner.id, is_public: false }).await?;

        let viewer = viewer_of_public_media().await?;
        let response = get(&app, "getArtists", &viewer, "").await?;

        assert_eq!(
            listed(&response["artists"], &artist)["albumCount"],
            1,
            "compilation: {private_album_is_compilation}"
        );
    }
    Ok(())
}

// QueryCountTest::listSubsonicArtists

#[laravel::test]
async fn get_artists_runs_as_many_queries_for_many_artists_as_for_few(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let queries = Arc::new(AtomicUsize::new(0));
    let counter = queries.clone();
    db::listen(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    });

    let mut counts = Vec::new();
    for records in [2, 8] {
        for _ in 0..records {
            let song = Song::factory().create().await?;
            create!(Interaction::factory() { user: &user, song: &song }).await?;
        }
        assert_ok(&get(&app, "getArtists", &user, "").await?);

        queries.store(0, Ordering::SeqCst);
        assert_ok(&get(&app, "getArtists", &user, "").await?);
        counts.push(queries.load(Ordering::SeqCst));
    }

    assert_eq!(counts[0], counts[1], "the query count grew with more records");
    Ok(())
}

// GetIndexesTest

#[laravel::test]
async fn get_indexes_buckets_artists_by_letter(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let mut newest = None;
    for name in ["Abba", "The Beatles"] {
        let artist = artist_of(&user, name).await?;
        album_of(&user, &artist, "Album").await?;
        newest = newest.max(artist.updated);
    }

    let response = get(&app, "getIndexes", &user, "").await?;

    assert_ok(&response);
    let indexes = &response["indexes"];
    assert_eq!(indexes["ignoredArticles"], "The El La Los Las Le Les");
    let expected = newest.expect("artists have updated_at");
    let expected = laravel::time::tz::Offset::UTC.to_timestamp(expected)?.as_millisecond();
    assert_eq!(indexes["lastModified"], expected);
    assert_eq!(letter(indexes, "A")["artist"][0]["name"], "Abba");
    assert_eq!(letter(indexes, "B")["artist"][0]["name"], "The Beatles");
    Ok(())
}

#[laravel::test]
async fn get_indexes_excludes_artists_without_albums(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    artist_of(&user, "Lonely").await?;

    let response = get(&app, "getIndexes", &user, "").await?;

    assert!(
        listed_artists(&response["indexes"])
            .iter()
            .all(|artist| artist["name"] != "Lonely")
    );
    assert!(response["indexes"]["lastModified"].is_i64());
    Ok(())
}

// GetMusicDirectoryTest

#[laravel::test]
async fn get_music_directory_lists_an_artists_albums(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = artist_of(&user, "Radiohead").await?;
    album_of(&user, &artist, "OK Computer").await?;
    album_of(&user, &artist, "In Rainbows").await?;

    let response = get(&app, "getMusicDirectory", &user, &format!("id={}", artist.id)).await?;

    let directory = &response["directory"];
    assert_eq!(directory["id"], artist.id.to_string());
    assert_eq!(directory["name"], "Radiohead");
    let children = directory["child"].as_array().unwrap();
    let titles: Vec<&Value> = children.iter().map(|child| &child["title"]).collect();
    assert_eq!(titles, ["In Rainbows", "OK Computer"]);
    for child in children {
        assert_keys(child, &ALBUM_CHILD_KEYS);
        assert_eq!(child["isDir"], true);
        assert_eq!(child["parent"], artist.id.to_string());
    }
    Ok(())
}

#[laravel::test]
async fn get_music_directory_lists_an_albums_songs(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let album = create!(Album::factory() { user: &user, raw_name: "Kid A" }).await?;
    for title in ["Everything In Its Right Place", "The National Anthem"] {
        create!(Song::factory() { album: &album, owner_id: user.id, raw_title: title }).await?;
    }

    let response = get(&app, "getMusicDirectory", &user, &format!("id={}", album.id)).await?;

    let directory = &response["directory"];
    assert_eq!(directory["id"], album.id.to_string());
    assert_eq!(directory["parent"], json!(album.artist_id));
    assert_eq!(directory["name"], "Kid A");
    let children = directory["child"].as_array().unwrap();
    let mut titles: Vec<&str> = children.iter().map(|child| child["title"].as_str().unwrap()).collect();
    titles.sort_unstable();
    assert_eq!(titles, ["Everything In Its Right Place", "The National Anthem"]);
    for child in children {
        assert_keys(child, &SONG_KEYS);
        assert_eq!(child["isDir"], false);
    }
    Ok(())
}

#[laravel::test]
async fn get_music_directory_of_an_unknown_id_is_code_70(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let response = get(&app, "getMusicDirectory", &user, "id=does-not-exist").await?;

    assert_error(&response, 70);
    assert_eq!(response["error"]["message"], "Directory not found.");
    Ok(())
}

// GetArtistTest

#[laravel::test]
async fn get_artist_returns_the_artist_with_albums(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = artist_of(&user, "Tool").await?;
    let aenima = album_of(&user, &artist, "Ænima").await?;
    album_of(&user, &artist, "Lateralus").await?;
    for length in [100.4, 100.4] {
        create!(Song::factory() { album: &aenima, artist: &artist, owner_id: user.id, length: length }).await?;
    }

    let response = get(&app, "getArtist", &user, &format!("id={}", artist.id)).await?;

    let payload = &response["artist"];
    assert_keys(payload, &ARTIST_KEYS);
    assert_eq!(payload["id"], artist.id.to_string());
    assert_eq!(payload["name"], "Tool");
    // `albumCount` comes first, as PHP's `+` keeps it.
    assert_eq!(payload.as_object().unwrap().keys().next().unwrap(), "albumCount");
    let albums = payload["album"].as_array().unwrap();
    for album in albums {
        assert_keys(album, &ALBUM_KEYS);
    }
    let by_name = |name: &str| albums.iter().find(|album| album["name"] == name).expect("the album is listed");
    assert_eq!(by_name("Ænima")["songCount"], 2);
    assert_eq!(by_name("Ænima")["duration"], 201);
    assert_eq!(by_name("Lateralus")["songCount"], 0);
    assert_eq!(by_name("Lateralus")["duration"], 0);
    Ok(())
}

#[laravel::test]
async fn get_artist_without_an_image_gets_cover_art_from_their_albums(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { user: &user, image: "" }).await?;
    create!(Album::factory() { user: &user, artist: &artist, cover: "cover.webp" }).await?;

    let response = get(&app, "getArtist", &user, &format!("id={}", artist.id)).await?;

    assert_eq!(response["artist"]["coverArt"], artist.id.to_string());
    Ok(())
}

#[laravel::test]
async fn get_artist_of_an_unknown_or_missing_id_fails(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    assert_error(&get(&app, "getArtist", &user, "id=does-not-exist").await?, 70);
    assert_error(&get(&app, "getArtist", &user, "").await?, 10);
    Ok(())
}

#[laravel::test]
async fn get_artist_album_count_includes_compilations_the_artist_appears_on(app: Application) -> laravel::Result<()> {
    let artist = artist_on_a_compilation(1).await?;

    let response = get(&app, "getArtist", &user_of(&artist).await?, &format!("id={}", artist.id)).await?;

    assert_eq!(response["artist"]["album"].as_array().unwrap().len(), 2);
    assert_eq!(response["artist"]["albumCount"], 2);
    Ok(())
}

// GetAlbumTest

#[laravel::test]
async fn get_album_returns_the_album_with_songs(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let album = create!(Album::factory() { user: &user, raw_name: "OK Computer" }).await?;
    for title in ["Airbag", "Paranoid Android"] {
        create!(Song::factory() { album: &album, owner_id: user.id, raw_title: title }).await?;
    }

    let response = get(&app, "getAlbum", &user, &format!("id={}", album.id)).await?;

    let payload = &response["album"];
    assert_keys(payload, &ALBUM_KEYS);
    assert_eq!(payload["id"], album.id.to_string());
    assert_eq!(payload["name"], "OK Computer");
    assert_eq!(payload["songCount"], 2);
    let mut titles: Vec<&str> = payload["song"]
        .as_array()
        .unwrap()
        .iter()
        .inspect(|song| assert_keys(song, &SONG_KEYS))
        .map(|song| song["title"].as_str().unwrap())
        .collect();
    titles.sort_unstable();
    assert_eq!(titles, ["Airbag", "Paranoid Android"]);
    Ok(())
}

#[laravel::test]
async fn get_album_gives_the_starred_date_only_when_favorited(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let favorited = create!(Album::factory() { user: &user }).await?;
    let other = create!(Album::factory() { user: &user }).await?;
    let favorited_at = hours_ago(48)?;
    create!(Favorite::factory() {
        user_id: user.id,
        favoriteable_type: FavoriteableType::Album,
        favoriteable_id: favorited.id.to_string(),
        created: favorited_at,
    })
    .await?;

    let response = get(&app, "getAlbum", &user, &format!("id={}", favorited.id)).await?;
    assert_eq!(response["album"]["starred"], iso8601(favorited_at));

    let response = get(&app, "getAlbum", &user, &format!("id={}", other.id)).await?;
    assert!(response["album"].get("starred").is_none());
    Ok(())
}

#[laravel::test]
async fn get_album_gives_the_played_date_of_its_most_recently_played_song(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let album = create!(Album::factory() { user: &user }).await?;
    let stale = create!(Song::factory() { album: &album, owner_id: user.id }).await?;
    let recent = create!(Song::factory() { album: &album, owner_id: user.id }).await?;
    let never_played = create!(Album::factory() { user: &user }).await?;
    create!(Song::factory() { album: &never_played, owner_id: user.id }).await?;
    create!(Interaction::factory() { user: &user, song: &stale, last_played_at: hours_ago(9 * 24)? }).await?;
    let last_played_at = hours_ago(1)?;
    create!(Interaction::factory() { user: &user, song: &recent, last_played_at: last_played_at }).await?;

    let response = get(&app, "getAlbum", &user, &format!("id={}", album.id)).await?;
    assert_eq!(response["album"]["played"], iso8601(last_played_at));

    let response = get(&app, "getAlbum", &user, &format!("id={}", never_played.id)).await?;
    assert!(response["album"].get("played").is_none());
    Ok(())
}

#[laravel::test]
async fn get_album_of_an_unknown_id_is_code_70(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    assert_error(&get(&app, "getAlbum", &user, "id=does-not-exist").await?, 70);
    Ok(())
}

#[laravel::test]
async fn get_album_flags_compilations(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    for (name, is_compilation) in [(Artist::VARIOUS_NAME, true), ("Radiohead", false)] {
        let album_artist = artist_of(&user, name).await?;
        let album = create!(Album::factory() { user: &user, artist: &album_artist }).await?;

        let response = get(&app, "getAlbum", &user, &format!("id={}", album.id)).await?;

        assert_eq!(response["album"]["isCompilation"], is_compilation, "{name}");
    }
    Ok(())
}

// GetSongTest

#[laravel::test]
async fn get_song_returns_the_song(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { owner_id: user.id, raw_title: "Karma Police", path: "/music/karma.flac" }).await?;

    let response = get(&app, "getSong", &user, &format!("id={}", song.id)).await?;

    let payload = &response["song"];
    assert_keys(payload, &SONG_KEYS);
    assert_eq!(payload["id"], song.id.to_string());
    assert_eq!(payload["title"], "Karma Police");
    assert_eq!(payload["suffix"], "flac");
    assert_eq!(payload["duration"], json!(song.length.round() as i64));
    Ok(())
}

#[laravel::test]
async fn get_song_gives_the_played_date_only_once_played(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let played = create!(Song::factory() { owner_id: user.id }).await?;
    let never_played = create!(Song::factory() { owner_id: user.id }).await?;
    let last_played_at = hours_ago(1)?;
    create!(Interaction::factory() { user: &user, song: &played, last_played_at: last_played_at }).await?;

    let response = get(&app, "getSong", &user, &format!("id={}", played.id)).await?;
    assert_eq!(response["song"]["played"], iso8601(last_played_at));

    let response = get(&app, "getSong", &user, &format!("id={}", never_played.id)).await?;
    assert!(response["song"].get("played").is_none());
    Ok(())
}

#[laravel::test]
async fn get_song_of_an_unknown_id_is_code_70(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    assert_error(&get(&app, "getSong", &user, "id=does-not-exist").await?, 70);
    Ok(())
}

#[laravel::test]
async fn get_song_exposes_the_album_artist_of_a_compilation_song(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let various = artist_of(&user, Artist::VARIOUS_NAME).await?;
    let compilation = create!(Album::factory() { user: &user, artist: &various }).await?;
    let radiohead = artist_of(&user, "Radiohead").await?;
    let song = create!(Song::factory() { album: &compilation, artist: &radiohead, owner_id: user.id }).await?;

    let response = get(&app, "getSong", &user, &format!("id={}", song.id)).await?;

    assert_eq!(response["song"]["displayAlbumArtist"], Artist::VARIOUS_NAME);
    assert_eq!(
        response["song"]["albumArtists"],
        json!([{ "id": various.id, "name": Artist::VARIOUS_NAME }])
    );
    assert_eq!(response["song"]["artistId"], radiohead.id.to_string());
    Ok(())
}

// GetGenresTest

#[laravel::test]
async fn get_genres_returns_genres_with_counts(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let rock = create!(Genre::factory() { name: "Rock" }).await?;
    let song = create!(Song::factory() { owner_id: user.id }).await?;
    db::table("genre_song")
        .insert(db::values! { genre_id: rock.id, song_id: song.id.to_string() })
        .await?;

    let response = get(&app, "getGenres", &user, "").await?;

    let genres = response["genres"]["genre"].as_array().unwrap();
    let rock = genres.iter().find(|genre| genre["value"] == "Rock").expect("Rock is listed");
    assert_eq!(rock, &json!({ "songCount": 1, "albumCount": 1, "value": "Rock" }));
    Ok(())
}

// MusicBrainzIdTest

#[laravel::test]
async fn musicbrainz_ids_show_on_songs_albums_and_artists(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { user: &user, mbid: ARTIST_MBID }).await?;
    let album = create!(Album::factory() { user: &user, artist: &artist, mbid: RELEASE_MBID }).await?;
    let song = create!(Song::factory() { album: &album, artist: &artist, owner_id: user.id, mbid: RECORDING_MBID }).await?;

    let response = get(&app, "getSong", &user, &format!("id={}", song.id)).await?;
    assert_eq!(response["song"]["musicBrainzId"], RECORDING_MBID);
    let response = get(&app, "getAlbum", &user, &format!("id={}", album.id)).await?;
    assert_eq!(response["album"]["musicBrainzId"], RELEASE_MBID);
    let response = get(&app, "getArtist", &user, &format!("id={}", artist.id)).await?;
    assert_eq!(response["artist"]["musicBrainzId"], ARTIST_MBID);
    Ok(())
}

#[laravel::test]
async fn musicbrainz_ids_are_left_out_when_unknown(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = create!(Artist::factory() { user: &user }).await?;
    let album = create!(Album::factory() { user: &user, artist: &artist }).await?;
    let song = create!(Song::factory() { album: &album, artist: &artist, owner_id: user.id }).await?;

    for (endpoint, id, key) in [
        ("getSong", song.id.to_string(), "song"),
        ("getAlbum", album.id.to_string(), "album"),
        ("getArtist", artist.id.to_string(), "artist"),
    ] {
        let response = get(&app, endpoint, &user, &format!("id={id}")).await?;
        assert_ok(&response);
        assert!(response[key].get("musicBrainzId").is_none(), "{endpoint}");
    }
    Ok(())
}
