//! Embeds: `POST api/embeds/resolve`, `GET api/embeds/{embed}/{options}` and the signed
//! `GET embeds/{embed}/stream/{song}/{options}`. Ports tests/Feature/EmbedTest.php,
//! tests/Feature/KoelPlus/EmbedTest.php, tests/Feature/StreamEmbedTest.php,
//! tests/Feature/KoelPlus/StreamEmbedTest.php and tests/Integration/Services/Embed/EmbedServiceTest.php.
//! The stream tests check which file is sent (the song or its preview transcode) where PHP's mock
//! the adapters.

use std::sync::Arc;

use app::enums::Edition;
use app::models::{
    Embed, EmbeddableType, Favorite, FavoriteableType, Playlist, PlaylistRole, PlaylistUser, Role, Song, Theme,
    Transcode, User, UserPreferences,
};
use app::services::embed;
use app::services::license::LicenseStatus;
use app::services::playlist_service;
use app::services::token_manager;
use app::values::embed::EmbedOptions;
use laravel::db::{self, col};
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const BLANK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/songs/blank.mp3");
const PREVIEW: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/songs/full.mp3");

/// `EmbedResource::JSON_STRUCTURE`.
const JSON_STRUCTURE: [&str; 6] = ["type", "id", "embeddable_type", "embeddable_id", "user_id", "embeddable"];
/// `EmbedResource::JSON_PUBLIC_STRUCTURE`.
const JSON_PUBLIC_STRUCTURE: [&str; 6] = ["type", "id", "embeddable_type", "embeddable_id", "embeddable", "playables"];
/// `EmbedOptionsResource::JSON_STRUCTURE`.
const OPTIONS_STRUCTURE: [&str; 4] = ["type", "theme", "layout", "preview"];

fn as_plus(app: &Application) {
    app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
}

fn embeds_disabled() -> Application {
    app::testing::configure().with_env("EMBED_ENABLED", "false").create()
}

async fn resolve(app: &Application, body: Value, user: &User) -> laravel::Result<TestResponse> {
    let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;
    Ok(app.post("/api/embeds/resolve").token(token).json(body).await)
}

async fn payload(app: &Application, embed: &Embed, options: &str, user: Option<&User>) -> laravel::Result<TestResponse> {
    let request = app
        .get(format!("/api/embeds/{}/{options}", embed.id))
        .header("accept", "application/json");
    Ok(match user {
        Some(user) => {
            let token = token_manager::create_token(user, &["*"]).await?.plain_text_token;
            request.token(token).await
        }
        None => request.await,
    })
}

fn public_structure(theme: Value) -> Value {
    json!({ "embed": JSON_PUBLIC_STRUCTURE, "options": OPTIONS_STRUCTURE, "theme": theme })
}

/// `EmbedOptions::make(..)->encrypt()` in the edition the test runs in.
fn options(theme: &str, preview: bool, edition: Edition) -> String {
    EmbedOptions::make(theme, "full", preview, edition).encrypt().expect("the options encrypt")
}

async fn owner_of(song: &Song) -> laravel::Result<User> {
    User::find_or_fail(song.owner_id.expect("the song has an owner")).await
}

fn album_of(song: &Song) -> String {
    song.album_id.clone().expect("the song has an album").to_string()
}

async fn embedding(owner: &User, kind: EmbeddableType, id: Option<String>) -> laravel::Result<Embed> {
    create!(Embed::factory() { user_id: owner.id, embeddable_type: kind, embeddable_id: id }).await
}

async fn favorite(user: &User, song: &Song, position: i64) -> laravel::Result<()> {
    create!(Favorite::factory() {
        user_id: user.id,
        favoriteable_type: FavoriteableType::Playable,
        favoriteable_id: song.id.to_string(),
        position: position,
    })
    .await?;
    Ok(())
}

async fn add_collaborator(playlist: &Playlist, user: &User) -> laravel::Result<()> {
    create!(PlaylistUser {
        user_id: user.id,
        playlist: playlist,
        role: PlaylistRole::Collaborator,
    })
    .await?;
    Ok(())
}

async fn viewer_of_public_media() -> laravel::Result<User> {
    let preferences = UserPreferences::default().set("include_public_media", json!(true))?;
    create!(User::factory() { preferences: preferences.to_column()? }).await
}

// tests/Feature/EmbedTest.php

#[laravel::test]
async fn resolve_for_embeddable(app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    let admin = User::factory().admin().create().await?;
    let body = json!({ "embeddable_id": song.id.to_string(), "embeddable_type": "playable" });

    let created = resolve(&app, body.clone(), &admin).await?;
    created
        .assert_status(201)
        .assert_json_structure(json!(JSON_STRUCTURE))
        .assert_json_path("user_id", admin.public_id.as_deref())
        .assert_json_path("embeddable.favorite", Value::Null);
    // Outside the payload route: no songs, and the embeddable song has no stream URL.
    let body = created.json();
    assert!(body.get("playables").is_none() && body["embeddable"].get("embed_stream_url").is_none(), "{body}");

    // The same embed again, now found rather than created.
    resolve(&app, body, &admin)
        .await?
        .assert_ok()
        .assert_json_path("id", created.json()["id"].clone());

    Ok(())
}

#[laravel::test]
async fn resolve_fails_if_user_doesnt_have_access_to_embeddable(app: Application) -> laravel::Result<()> {
    let playlist = Playlist::factory().create().await?;
    let user = User::factory().create().await?;

    resolve(&app, json!({ "embeddable_id": playlist.id.to_string(), "embeddable_type": "playlist" }), &user)
        .await?
        .assert_forbidden();

    Ok(())
}

/// `provideEmbedsWithTheirSong`: an embed of each kind, with the one song it plays.
async fn embeds_with_their_song() -> laravel::Result<Vec<(Embed, Song)>> {
    let mut embeds = Vec::new();

    let song = Song::factory().create().await?;
    let owner = owner_of(&song).await?;
    embeds.push((embedding(&owner, EmbeddableType::Playable, Some(song.id.to_string())).await?, song));

    let song = Song::factory().create().await?;
    let owner = owner_of(&song).await?;
    embeds.push((embedding(&owner, EmbeddableType::Album, Some(album_of(&song))).await?, song));

    let song = Song::factory().create().await?;
    let owner = owner_of(&song).await?;
    let artist = song.artist_id.clone().expect("the song has an artist");
    embeds.push((embedding(&owner, EmbeddableType::Artist, Some(artist.to_string())).await?, song));

    let owner = User::factory().create().await?;
    let playlist = Playlist::factory().owned_by(&owner).create().await?;
    let song = create!(Song::factory() { owner_id: owner.id }).await?;
    playlist_service::add_playables(&playlist, &[song.id.to_string()], &owner).await?;
    embeds.push((embedding(&owner, EmbeddableType::Playlist, Some(playlist.id.to_string())).await?, song));

    Ok(embeds)
}

#[laravel::test]
async fn get_payload(app: Application) -> laravel::Result<()> {
    let options = options("classic", false, Edition::Community);
    let viewer = User::factory().create().await?;

    for (embed, song) in embeds_with_their_song().await? {
        payload(&app, &embed, &options, Some(&viewer))
            .await?
            .assert_ok()
            .assert_json_structure(public_structure(json!(null)));

        // Without authentication too.
        let response = payload(&app, &embed, &options, None).await?;
        response
            .assert_ok()
            .assert_json_structure(public_structure(json!(null)))
            .assert_json_count_at("embed.playables", 1)
            .assert_json_path("embed.playables.0.id", song.id.to_string())
            .assert_json_path("theme", Value::Null);
        // The embedding route leaves out the owner and the viewer's fields, and signs a stream URL.
        let body = response.json();
        assert!(body["embed"].get("user_id").is_none(), "{body}");
        let first = &body["embed"]["playables"][0];
        assert!(first.get("favorite").is_none() && first.get("lyrics").is_none(), "{first}");
        let url = first["embed_stream_url"].as_str().expect("a stream URL");
        assert!(
            url.contains(&format!("/embeds/{}/stream/{}/{options}?expires=", embed.id, song.id)),
            "{url}"
        );
    }

    Ok(())
}

#[laravel::test]
async fn get_payload_throws_not_found_if_embeddable_is_not_available_any_more(app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    let embed = embedding(&owner_of(&song).await?, EmbeddableType::Playable, Some(song.id.to_string())).await?;
    db::table("songs").filter(col("id").eq(song.id.to_string())).delete().await?;

    payload(&app, &embed, &options("classic", false, Edition::Community), None)
        .await?
        .assert_not_found();

    Ok(())
}

#[laravel::test(app = embeds_disabled)]
async fn resolve_returns_not_found_when_embedding_disabled(app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    let admin = User::factory().admin().create().await?;

    resolve(&app, json!({ "embeddable_id": song.id.to_string(), "embeddable_type": "playable" }), &admin)
        .await?
        .assert_not_found();

    Ok(())
}

#[laravel::test(app = embeds_disabled)]
async fn get_payload_returns_not_found_when_embedding_disabled(app: Application) -> laravel::Result<()> {
    let embed = Embed::factory().create().await?;

    payload(&app, &embed, &options("classic", false, Edition::Community), None)
        .await?
        .assert_not_found()
        // The throttle runs first, as PHP's middleware priority has it.
        .assert_header("x-ratelimit-limit", "60");

    Ok(())
}

#[laravel::test]
async fn resolve_for_favorites(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    let response = resolve(&app, json!({ "embeddable_type": "favorites" }), &user).await?;
    response
        .assert_status(201)
        .assert_json_structure(json!(JSON_STRUCTURE))
        .assert_json_path("embeddable_id", Value::Null)
        .assert_json_path("embeddable", json!({ "type": "favorites", "owner_name": user.name }));

    resolve(&app, json!({ "embeddable_type": "favorites" }), &user)
        .await?
        .assert_ok()
        .assert_json_path("id", response.json()["id"].clone());

    Ok(())
}

#[laravel::test]
async fn get_payload_for_favorites_returns_the_current_favorites(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    favorite(&user, &create!(Song::factory() { owner_id: user.id }).await?, 0).await?;
    let embed = embedding(&user, EmbeddableType::Favorites, None).await?;

    let later = create!(Song::factory() { owner_id: user.id }).await?;
    favorite(&user, &later, 1).await?;
    // Someone else's favorite.
    Favorite::factory().create().await?;

    payload(&app, &embed, &options("classic", false, Edition::Community), None)
        .await?
        .assert_ok()
        .assert_json_count_at("embed.playables", 2)
        .assert_json_path("embed.playables.1.id", later.id.to_string());

    Ok(())
}

#[laravel::test]
async fn resolve_validates_like_php(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;

    resolve(&app, json!({}), &user)
        .await?
        .assert_status(422)
        .assert_json_path("errors.embeddable_id.0", "The embeddable id field is required.")
        .assert_json_path("errors.embeddable_type.0", "The embeddable type field is required.");
    resolve(&app, json!({ "embeddable_type": "favorites", "embeddable_id": 5 }), &user)
        .await?
        .assert_status(422)
        .assert_json_path("errors.embeddable_id.0", "The embeddable id must be a string.");
    resolve(&app, json!({ "embeddable_type": "Album", "embeddable_id": "x" }), &user)
        .await?
        .assert_status(422)
        .assert_json_path("errors.embeddable_type.0", "The selected embeddable type is invalid.");
    resolve(&app, json!({ "embeddable_type": "album", "embeddable_id": "nope" }), &user)
        .await?
        .assert_not_found();

    Ok(())
}

// tests/Feature/KoelPlus/EmbedTest.php

#[laravel::test]
async fn get_payload_with_custom_theme(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let embed = Embed::factory().create().await?;
    let owner = User::find_or_fail(embed.user_id).await?;
    let theme = create!(Theme::factory() { user: &owner }).await?;
    let options = options(&theme.id, false, Edition::Plus);
    let structure = public_structure(json!(["type", "id", "name", "thumbnail_color", "thumbnail_image", "properties"]));

    let viewer = User::factory().create().await?;
    payload(&app, &embed, &options, Some(&viewer))
        .await?
        .assert_ok()
        .assert_json_structure(structure.clone());
    payload(&app, &embed, &options, None)
        .await?
        .assert_ok()
        .assert_json_structure(structure)
        .assert_json_path("theme.id", theme.id.as_str())
        .assert_json_path("options.theme", theme.id.as_str());

    Ok(())
}

#[laravel::test]
async fn get_payload_ignores_another_users_theme(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let embed = Embed::factory().create().await?;
    let theme = Theme::factory().create().await?;

    payload(&app, &embed, &options(&theme.id, false, Edition::Plus), None)
        .await?
        .assert_ok()
        .assert_json_path("theme", Value::Null);

    Ok(())
}

#[laravel::test]
async fn embed_an_album_or_artist_shared_by_another_user(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let owner = User::factory().create().await?;
    let song = create!(Song::factory().public() { owner_id: owner.id }).await?;
    let viewer = viewer_of_public_media().await?;

    resolve(&app, json!({ "embeddable_id": album_of(&song), "embeddable_type": "album" }), &viewer)
        .await?
        .assert_status(201);
    let artist = song.artist_id.clone().expect("the song has an artist").to_string();
    resolve(&app, json!({ "embeddable_id": artist, "embeddable_type": "artist" }), &viewer)
        .await?
        .assert_status(201);

    Ok(())
}

#[laravel::test]
async fn guest_cannot_embed(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let guest = User::factory().guest().create().await?;
    assert_eq!(guest.role().await?, Role::Guest);
    let song = Song::factory().public().create().await?;
    let playlist = Playlist::factory().create().await?;
    add_collaborator(&playlist, &guest).await?;

    for (kind, id) in [
        ("playable", json!(song.id.to_string())),
        ("album", json!(album_of(&song))),
        ("artist", json!(song.artist_id.clone().map(|id| id.to_string()))),
        ("playlist", json!(playlist.id.to_string())),
        ("favorites", Value::Null),
    ] {
        resolve(&app, json!({ "embeddable_id": id, "embeddable_type": kind }), &guest)
            .await?
            .assert_forbidden();
    }

    Ok(())
}

#[laravel::test]
async fn cannot_embed_an_album_not_shared_with_the_user(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let owner = User::factory().create().await?;
    let song = create!(Song::factory().private() { owner_id: owner.id }).await?;
    let user = User::factory().create().await?;

    resolve(&app, json!({ "embeddable_id": album_of(&song), "embeddable_type": "album" }), &user)
        .await?
        .assert_forbidden();

    Ok(())
}

#[laravel::test]
async fn stop_serving_an_embed_once_its_creator_loses_access(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let playlist = Playlist::factory().create().await?;
    let collaborator = User::factory().create().await?;
    add_collaborator(&playlist, &collaborator).await?;
    let embed = embedding(&collaborator, EmbeddableType::Playlist, Some(playlist.id.to_string())).await?;
    let options = options("classic", false, Edition::Plus);

    payload(&app, &embed, &options, None).await?.assert_ok();

    db::table("playlist_user")
        .filter(col("playlist_id").eq(playlist.id.to_string()))
        .filter(col("user_id").eq(collaborator.id))
        .delete()
        .await?;

    payload(&app, &embed, &options, None).await?.assert_not_found();

    Ok(())
}

#[laravel::test]
async fn favorites_embed_skips_songs_the_owner_cannot_access(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let user = User::factory().create().await?;
    let accessible = create!(Song::factory() { owner_id: user.id }).await?;
    let other_users_private = Song::factory().private().create().await?;
    favorite(&user, &accessible, 0).await?;
    favorite(&user, &other_users_private, 1).await?;
    let embed = embedding(&user, EmbeddableType::Favorites, None).await?;

    payload(&app, &embed, &options("classic", false, Edition::Plus), None)
        .await?
        .assert_ok()
        .assert_json_count_at("embed.playables", 1)
        .assert_json_path("embed.playables.0.id", accessible.id.to_string());

    Ok(())
}

// tests/Feature/StreamEmbedTest.php and tests/Feature/KoelPlus/StreamEmbedTest.php

/// A local song at blank.mp3, optionally with a preview transcode at full.mp3, and the signed stream
/// URL its embed's payload gives in preview mode or not.
async fn stream_url(app: &Application, edition: Edition, with_preview: bool, preview_mode: bool) -> laravel::Result<String> {
    let owner = User::factory().create().await?;
    let song = create!(Song::factory() { owner_id: owner.id, path: BLANK, mtime: 0 }).await?;
    if with_preview {
        let size = i64::try_from(std::fs::metadata(PREVIEW)?.len()).expect("a small file");
        create!(Transcode::factory().as_preview() { song_id: song.id.clone(), location: PREVIEW, file_size: size })
            .await?;
    }
    let embed = embedding(&owner, EmbeddableType::Playable, Some(song.id.to_string())).await?;

    let response = payload(app, &embed, &options("classic", preview_mode, edition), None).await?;
    response.assert_ok();
    let url = response.json()["embed"]["playables"][0]["embed_stream_url"]
        .as_str()
        .expect("a stream URL")
        .to_owned();

    Ok(url)
}

async fn streamed(app: &Application, url: &str) -> TestResponse {
    let parsed = url::Url::parse(url).expect("an absolute URL");
    app.get(format!("{}?{}", parsed.path(), parsed.query().unwrap_or_default())).await
}

#[laravel::test]
async fn stream_the_original_on_community_even_in_preview_mode(app: Application) -> laravel::Result<()> {
    let url = stream_url(&app, Edition::Community, true, true).await?;

    let response = streamed(&app, &url).await;
    response.assert_ok();
    assert_eq!(response.text(), String::from_utf8_lossy(&std::fs::read(BLANK)?));

    Ok(())
}

#[laravel::test]
async fn stream_the_original_when_the_song_has_no_preview(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let url = stream_url(&app, Edition::Plus, false, true).await?;

    let response = streamed(&app, &url).await;
    response.assert_ok();
    assert_eq!(response.text(), String::from_utf8_lossy(&std::fs::read(BLANK)?));

    Ok(())
}

#[laravel::test]
async fn stream_the_preview_in_preview_mode(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let url = stream_url(&app, Edition::Plus, true, true).await?;

    let response = streamed(&app, &url).await;
    response.assert_ok();
    assert_eq!(response.text(), String::from_utf8_lossy(&std::fs::read(PREVIEW)?));

    Ok(())
}

#[laravel::test]
async fn stream_the_original_outside_preview_mode(app: Application) -> laravel::Result<()> {
    as_plus(&app);
    let url = stream_url(&app, Edition::Plus, true, false).await?;

    let response = streamed(&app, &url).await;
    response.assert_ok();
    assert_eq!(response.text(), String::from_utf8_lossy(&std::fs::read(BLANK)?));

    // A changed signature is refused.
    let (unchanged, last) = url.split_at(url.len() - 1);
    let tampered = format!("{unchanged}{}", if last == "0" { "1" } else { "0" });
    assert_ne!(tampered, url);
    streamed(&app, &tampered).await.assert_forbidden();

    Ok(())
}

// tests/Integration/Services/Embed/EmbedServiceTest.php

#[laravel::test]
async fn resolve_embed_returns_the_same_embed_for_the_same_embeddable(_app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    let user = User::factory().create().await?;
    let embeddable = embed::find_embeddable(EmbeddableType::Playable, Some(song.id.as_str()), &user)
        .await?
        .expect("the song");

    let (resolved, created) = embed::resolve_embed(EmbeddableType::Playable, &embeddable, &user).await?;
    assert!(created);
    assert_eq!(resolved.embeddable_type, EmbeddableType::Playable);
    assert_eq!(resolved.embeddable_id.as_deref(), Some(song.id.as_str()));
    assert_eq!(resolved.user_id, user.id);

    let (again, created) = embed::resolve_embed(EmbeddableType::Playable, &embeddable, &user).await?;
    assert!(!created);
    assert_eq!(again.id, resolved.id);

    let other = User::factory().create().await?;
    let (others, _) = embed::resolve_embed(EmbeddableType::Playable, &embeddable, &other).await?;
    assert_ne!(others.id, resolved.id);

    Ok(())
}

#[laravel::test]
async fn resolve_embed_returns_the_same_favorites_embed_without_an_embeddable_id(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let favorites = embed::find_embeddable(EmbeddableType::Favorites, None, &user)
        .await?
        .expect("the owner");

    let (resolved, _) = embed::resolve_embed(EmbeddableType::Favorites, &favorites, &user).await?;
    assert_eq!(resolved.embeddable_id, None);
    let (again, created) = embed::resolve_embed(EmbeddableType::Favorites, &favorites, &user).await?;
    assert!(!created);
    assert_eq!(again.id, resolved.id);

    let other = User::factory().create().await?;
    let theirs = embed::find_embeddable(EmbeddableType::Favorites, None, &other)
        .await?
        .expect("the owner");
    let (others, _) = embed::resolve_embed(EmbeddableType::Favorites, &theirs, &other).await?;
    assert_ne!(others.id, resolved.id);

    Ok(())
}
