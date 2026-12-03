//! Subsonic lyrics and info: ports of tests/Feature/Subsonic/GetLyricsTest,
//! GetLyricsBySongIdTest, GetArtistInfoTest, GetArtistInfo2Test, GetAlbumInfoTest,
//! GetAlbumInfo2Test and tests/Feature/KoelPlus/Subsonic/GetLyricsTest. ParsedLyrics itself is
//! tested in `values::parsed_lyrics`.

use std::sync::Arc;

use app::enums::Edition;
use app::models::{Album, Artist, Song, User};
use app::services::integrations::encyclopedia_service::Encyclopedia;
use app::services::license::LicenseStatus;
use app::values::{AlbumInformation, ArtistInformation, Text};
use async_trait::async_trait;
use laravel::http::client;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

/// Answers every lookup with the same entry, or with none.
#[derive(Default)]
struct FakeEncyclopedia {
    artist: Option<ArtistInformation>,
    album: Option<AlbumInformation>,
}

#[async_trait]
impl Encyclopedia for FakeEncyclopedia {
    async fn get_artist_information(&self, _artist: &Artist) -> laravel::Result<Option<ArtistInformation>> {
        Ok(self.artist.clone())
    }

    async fn get_album_information(&self, _album: &Album) -> laravel::Result<Option<AlbumInformation>> {
        Ok(self.album.clone())
    }
}

impl FakeEncyclopedia {
    fn install(self, app: &Application) {
        app.swap_as(Arc::new(self) as Arc<dyn Encyclopedia>);
    }
}

/// `USE_MUSICBRAINZ=false`, so no external metadata call happens.
fn without_musicbrainz() -> Application {
    app::testing::configure().with_env("USE_MUSICBRAINZ", "false").create()
}

/// The response's raw body, a Subsonic `ok`.
async fn get(app: &Application, endpoint: &str, user: &User, query: &str) -> laravel::Result<String> {
    let key = user.subsonic_api_key.as_deref().expect("new users get a key");
    let response = app
        .get(format!("/rest/{endpoint}.view?apiKey={key}&f=json&{query}"))
        .await;
    response.assert_ok();

    Ok(response.text())
}

/// The response's raw body in XML, the default format.
async fn get_xml(app: &Application, endpoint: &str, user: &User, query: &str) -> laravel::Result<String> {
    let key = user.subsonic_api_key.as_deref().expect("new users get a key");
    let response = app.get(format!("/rest/{endpoint}.view?apiKey={key}&{query}")).await;
    response.assert_ok();

    Ok(response.text())
}

fn payload(body: &str) -> Value {
    serde_json::from_str::<Value>(body).expect("the body is JSON")["subsonic-response"].clone()
}

/// Whether the value at `key` is PHP's `new stdClass()`: an object, not an empty list.
fn is_empty_object(response: &Value, key: &str) -> bool {
    matches!(&response[key], Value::Object(map) if map.is_empty())
}

async fn artist_of(user: &User, name: &str) -> laravel::Result<Artist> {
    // No image of the artist's own: the service would show it over the encyclopedia's.
    create!(Artist::factory() { user: user, raw_name: name, image: "" }).await
}

async fn album_of(user: &User, artist: &Artist, name: &str) -> laravel::Result<Album> {
    create!(Album::factory() { user: user, artist: artist, raw_name: name, cover: "" }).await
}

// GetLyricsTest

#[laravel::test]
async fn get_lyrics_returns_lyrics_for_matching_artist_and_title(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = artist_of(&user, "Muse").await?;
    let album = album_of(&user, &artist, "Absolution").await?;
    create!(Song::factory() {
        album: &album,
        artist: &artist,
        raw_title: "Hysteria",
        raw_lyrics: "It's bugging me\nGrating me",
        owner_id: user.id,
    })
    .await?;

    let body = payload(&get(&app, "getLyrics", &user, "artist=Muse&title=Hysteria").await?);

    assert_eq!(body["status"], "ok");
    assert_eq!(body["lyrics"]["artist"], "Muse");
    assert_eq!(body["lyrics"]["title"], "Hysteria");
    assert_eq!(body["lyrics"]["value"], "It's bugging me\nGrating me");
    Ok(())
}

#[laravel::test]
async fn get_lyrics_returns_empty_lyrics_when_no_song_matches(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let body = payload(&get(&app, "getLyrics", &user, "artist=Nobody&title=Nothing").await?);

    assert_eq!(body["status"], "ok");
    assert!(is_empty_object(&body, "lyrics"), "{body}");
    Ok(())
}

#[laravel::test]
async fn get_lyrics_returns_empty_lyrics_when_song_has_no_lyrics(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = artist_of(&user, "Silent").await?;
    let album = album_of(&user, &artist, "Quiet").await?;
    create!(Song::factory() {
        album: &album,
        artist: &artist,
        raw_title: "Wordless",
        raw_lyrics: "",
        owner_id: user.id,
    })
    .await?;

    let body = payload(&get(&app, "getLyrics", &user, "artist=Silent&title=Wordless").await?);

    assert!(is_empty_object(&body, "lyrics"), "{body}");
    Ok(())
}

// KoelPlus/Subsonic/GetLyricsTest

#[laravel::test]
async fn other_users_song_lyrics_are_not_returned(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    let owner = User::factory().create().await?;
    let requester = User::factory().create().await?;
    let artist = artist_of(&owner, "Muse").await?;
    let album = album_of(&owner, &artist, "Absolution").await?;
    create!(Song::factory() {
        album: &album,
        artist: &artist,
        raw_title: "Hysteria",
        raw_lyrics: "Secret lyrics",
        owner_id: owner.id,
        is_public: false,
    })
    .await?;

    let body = payload(&get(&app, "getLyrics", &requester, "artist=Muse&title=Hysteria").await?);

    assert_eq!(body["status"], "ok");
    assert!(is_empty_object(&body, "lyrics"), "{body}");
    Ok(())
}

// GetLyricsBySongIdTest

#[laravel::test]
async fn get_lyrics_by_song_id_returns_structured_lyrics(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let artist = artist_of(&user, "Radiohead").await?;
    let album = album_of(&user, &artist, "Kid A").await?;
    let song = create!(Song::factory() {
        album: &album,
        artist: &artist,
        raw_title: "Karma Police",
        raw_lyrics: "Line one\nLine two\nLine three",
        owner_id: user.id,
    })
    .await?;

    let body = payload(&get(&app, "getLyricsBySongId", &user, &format!("id={}", song.id)).await?);

    assert_eq!(body["status"], "ok");
    let structured = &body["lyricsList"]["structuredLyrics"][0];
    assert_eq!(structured["displayArtist"], "Radiohead");
    assert_eq!(structured["displayTitle"], "Karma Police");
    assert_eq!(structured["lang"], "und");
    assert_eq!(structured["offset"], 0);
    assert_eq!(structured["synced"], false);
    assert_eq!(
        structured["line"],
        json!([{ "value": "Line one" }, { "value": "Line two" }, { "value": "Line three" }])
    );
    Ok(())
}

#[laravel::test]
async fn get_lyrics_by_song_id_returns_synced_lyrics_when_timestamps_present(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() {
        raw_title: "Karma Police",
        raw_lyrics: "[00:12.34]Karma police\n[00:15.00]Arrest this man",
        owner_id: user.id,
    })
    .await?;

    let body = payload(&get(&app, "getLyricsBySongId", &user, &format!("id={}", song.id)).await?);

    let structured = &body["lyricsList"]["structuredLyrics"][0];
    assert_eq!(structured["synced"], true);
    assert_eq!(
        structured["line"],
        json!([
            { "start": 12_340, "value": "Karma police" },
            { "start": 15_000, "value": "Arrest this man" },
        ])
    );
    Ok(())
}

#[laravel::test]
async fn get_lyrics_by_song_id_empty_lyrics_returns_empty_list(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let song = create!(Song::factory() { raw_lyrics: "", owner_id: user.id }).await?;

    let body = payload(&get(&app, "getLyricsBySongId", &user, &format!("id={}", song.id)).await?);

    assert_eq!(body["lyricsList"]["structuredLyrics"], json!([]));
    Ok(())
}

// GetArtistInfoTest

#[laravel::test(app = without_musicbrainz)]
async fn get_artist_info_returns_biography_from_encyclopedia(app: Application) -> laravel::Result<()> {
    // The image URL stays as the encyclopedia gave it: PHP's test mocks the whole service, so no
    // image is downloaded, and a stray request here fails the download without changing the entry.
    let _http = client::fake().prevent_stray_requests();
    FakeEncyclopedia {
        artist: Some(ArtistInformation::make(
            Some("https://www.last.fm/artist/Foo".to_owned()),
            Some("https://example.test/artist.jpg".to_owned()),
            Text::new("About the artist", "Full text"),
        )),
        ..Default::default()
    }
    .install(&app);
    let user = User::factory().create().await?;
    let artist = artist_of(&user, "Foo").await?;

    let body = payload(&get(&app, "getArtistInfo", &user, &format!("id={}", artist.id)).await?);

    assert_eq!(body["artistInfo"]["biography"], "About the artist");
    assert_eq!(body["artistInfo"]["lastFmUrl"], "https://www.last.fm/artist/Foo");
    assert_eq!(body["artistInfo"]["smallImageUrl"], "https://example.test/artist.jpg");
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn get_artist_info_returns_empty_artist_info_when_encyclopedia_returns_null(app: Application) -> laravel::Result<()> {
    FakeEncyclopedia::default().install(&app);
    let user = User::factory().create().await?;
    let artist = artist_of(&user, "Foo").await?;

    let body = payload(&get(&app, "getArtistInfo", &user, &format!("id={}", artist.id)).await?);

    assert!(is_empty_object(&body, "artistInfo"), "{body}");
    Ok(())
}

// GetArtistInfo2Test

#[laravel::test(app = without_musicbrainz)]
async fn get_artist_info2_returns_biography_from_encyclopedia(app: Application) -> laravel::Result<()> {
    let _http = client::fake().prevent_stray_requests();
    FakeEncyclopedia {
        artist: Some(ArtistInformation::make(
            Some("https://www.last.fm/music/Foo".to_owned()),
            Some("https://example.test/foo.jpg".to_owned()),
            Text::new("Short bio", "Full bio"),
        )),
        ..Default::default()
    }
    .install(&app);
    let user = User::factory().create().await?;
    let artist = artist_of(&user, "Foo").await?;

    let body = payload(&get(&app, "getArtistInfo2", &user, &format!("id={}", artist.id)).await?);

    assert_eq!(body["artistInfo2"]["biography"], "Short bio");
    assert_eq!(body["artistInfo2"]["lastFmUrl"], "https://www.last.fm/music/Foo");
    assert_eq!(body["artistInfo2"]["smallImageUrl"], "https://example.test/foo.jpg");
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn get_artist_info2_returns_empty_when_there_is_no_information(app: Application) -> laravel::Result<()> {
    FakeEncyclopedia {
        artist: Some(ArtistInformation::default()),
        ..Default::default()
    }
    .install(&app);
    let user = User::factory().create().await?;
    let artist = artist_of(&user, "Foo").await?;

    let body = payload(&get(&app, "getArtistInfo2", &user, &format!("id={}", artist.id)).await?);

    assert!(is_empty_object(&body, "artistInfo2"), "{body}");
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn get_artist_info2_returns_empty_when_encyclopedia_returns_null(app: Application) -> laravel::Result<()> {
    FakeEncyclopedia::default().install(&app);
    let user = User::factory().create().await?;
    let artist = artist_of(&user, "Foo").await?;

    let body = payload(&get(&app, "getArtistInfo2", &user, &format!("id={}", artist.id)).await?);

    assert!(is_empty_object(&body, "artistInfo2"), "{body}");
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn get_artist_info2_returns_empty_artist_info2_element_in_xml_when_encyclopedia_returns_null(
    app: Application,
) -> laravel::Result<()> {
    FakeEncyclopedia::default().install(&app);
    let user = User::factory().create().await?;
    let artist = artist_of(&user, "Foo").await?;

    let xml = get_xml(&app, "getArtistInfo2", &user, &format!("id={}", artist.id)).await?;

    assert_eq!(xml.matches("<artistInfo2/>").count(), 1, "{xml}");
    Ok(())
}

// GetAlbumInfoTest

#[laravel::test(app = without_musicbrainz)]
async fn get_album_info_returns_empty_album_info_object_when_there_is_no_information(app: Application) -> laravel::Result<()> {
    FakeEncyclopedia {
        album: Some(AlbumInformation::default()),
        ..Default::default()
    }
    .install(&app);
    let user = User::factory().create().await?;
    let artist = artist_of(&user, "Foo").await?;
    let album = album_of(&user, &artist, "Bar").await?;

    let body = payload(&get(&app, "getAlbumInfo", &user, &format!("id={}", album.id)).await?);

    assert!(is_empty_object(&body, "albumInfo"), "{body}");
    Ok(())
}

// GetAlbumInfo2Test

#[laravel::test(app = without_musicbrainz)]
async fn get_album_info2_returns_notes_from_encyclopedia(app: Application) -> laravel::Result<()> {
    let _http = client::fake().prevent_stray_requests();
    FakeEncyclopedia {
        album: Some(AlbumInformation::make(
            Some("https://www.last.fm/album/Foo".to_owned()),
            Some("https://example.test/cover.jpg".to_owned()),
            Text::new("About the album", "Full text"),
            Vec::new(),
        )),
        ..Default::default()
    }
    .install(&app);
    let user = User::factory().create().await?;
    let artist = artist_of(&user, "Foo").await?;
    let album = album_of(&user, &artist, "Bar").await?;

    let body = payload(&get(&app, "getAlbumInfo2", &user, &format!("id={}", album.id)).await?);

    assert_eq!(body["albumInfo"]["notes"], "About the album");
    assert_eq!(body["albumInfo"]["lastFmUrl"], "https://www.last.fm/album/Foo");
    assert_eq!(body["albumInfo"]["smallImageUrl"], "https://example.test/cover.jpg");
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn get_album_info2_writes_notes_as_child_elements_in_xml(app: Application) -> laravel::Result<()> {
    FakeEncyclopedia {
        album: Some(AlbumInformation::make(
            Some("https://www.last.fm/album/Foo".to_owned()),
            None,
            Text::new("About the album", "Full text"),
            Vec::new(),
        )),
        ..Default::default()
    }
    .install(&app);
    let user = User::factory().create().await?;
    let artist = artist_of(&user, "Foo").await?;
    let album = album_of(&user, &artist, "Bar").await?;

    let xml = get_xml(&app, "getAlbumInfo2", &user, &format!("id={}", album.id)).await?;

    assert!(xml.contains("<notes>About the album</notes>"), "{xml}");
    assert!(xml.contains("<lastFmUrl>https://www.last.fm/album/Foo</lastFmUrl>"), "{xml}");
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn get_album_info2_returns_empty_when_encyclopedia_returns_null(app: Application) -> laravel::Result<()> {
    FakeEncyclopedia::default().install(&app);
    let user = User::factory().create().await?;
    let artist = artist_of(&user, "Foo").await?;
    let album = album_of(&user, &artist, "Bar").await?;

    let body = payload(&get(&app, "getAlbumInfo2", &user, &format!("id={}", album.id)).await?);

    assert!(is_empty_object(&body, "albumInfo"), "{body}");
    Ok(())
}

#[laravel::test(app = without_musicbrainz)]
async fn get_album_info2_returns_empty_album_info_element_in_xml_when_encyclopedia_returns_null(
    app: Application,
) -> laravel::Result<()> {
    FakeEncyclopedia::default().install(&app);
    let user = User::factory().create().await?;
    let artist = artist_of(&user, "Foo").await?;
    let album = album_of(&user, &artist, "Bar").await?;

    let xml = get_xml(&app, "getAlbumInfo2", &user, &format!("id={}", album.id)).await?;

    assert_eq!(xml.matches("<albumInfo/>").count(), 1, "{xml}");
    Ok(())
}
