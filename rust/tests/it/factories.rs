//! The test factories (database/factories) and the settings seeder (database/seeders).
//!
//! Where PHP and the legacy checkout exist, one of every model made by its factory is read back
//! through PHP's models. That check returns early in Rust CI, which has no PHP.

use std::path::Path;

use app::models::*;
use app::testing::SharedDatabase;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::{Map, Value, json};

#[laravel::test]
async fn users_get_the_defaults_and_states_tests_rely_on(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    assert!(laravel::hash::check("secret", user.password.as_ref().expect("a password")).await);
    assert_eq!(user.organization_id, Organization::default_organization().await?.id);
    assert!(user.decoded_preferences()?.lastfm_session_key.is_some());
    assert_eq!(user.role().await?, Role::default_role());

    for (factory, role) in [
        (User::factory().admin(), Role::Admin),
        (User::factory().manager(), Role::Manager),
        (User::factory().guest(), Role::Guest),
    ] {
        assert_eq!(factory.create().await?.role().await?, role);
    }

    let prospect = User::factory().prospect().create().await?;
    assert!(prospect.is_prospect());
    let inviter = User::find_or_fail(prospect.invited_by_id.expect("an inviter")).await?;
    assert!(inviter.has_role(Role::Admin).await?);

    Ok(())
}

#[laravel::test]
async fn songs_take_their_names_artist_and_owner_from_the_album(_app: Application) -> laravel::Result<()> {
    let song = Song::factory().create().await?;
    let album = Album::find_or_fail(song.album_id.clone().expect("an album")).await?;
    let artist = Artist::find_or_fail(album.artist_id.clone().expect("an artist")).await?;
    assert_eq!(album.artist_name.as_deref(), Some(artist.name().as_str()));
    assert_ne!(
        album.user_id, artist.user_id,
        "the album and its artist each get a new user"
    );
    assert_eq!(song.album_name, Some(album.name()));
    assert_eq!(song.artist_id, album.artist_id);
    assert_eq!(song.artist_name, album.artist_name);
    assert_eq!(song.owner_id, album.user_id);
    assert!(song.is_public);

    // Another album given to the create, and a column the create sets, win.
    let other = Album::factory().create().await?;
    let owner = User::factory().create().await?;
    let song = create!(Song::factory() {
        album: &other,
        album_name: "Set by the test",
    })
    .await?;
    assert_eq!(song.album_id.as_ref(), Some(&other.id));
    assert_eq!(song.album_name.as_deref(), Some("Set by the test"));
    assert_eq!(song.artist_id, other.artist_id);
    assert_eq!(song.owner_id, other.user_id);
    let song = Song::factory().private().for_(Song::owner, &owner).create().await?;
    assert_eq!(song.owner_id, Some(owner.id));
    assert!(!song.is_public);

    let episode = Song::factory().as_episode().create().await?;
    assert!(episode.is_episode());
    assert_eq!(
        (episode.album_id, episode.owner_id, episode.artist_id),
        (None, None, None)
    );
    assert!(episode.episode_metadata.link.is_some());
    Podcast::find_or_fail(episode.podcast_id.expect("a podcast")).await?;

    Ok(())
}

#[laravel::test]
async fn playlists_get_an_owner(_app: Application) -> laravel::Result<()> {
    let owners = async |playlist: &Playlist| -> laravel::Result<Vec<(i64, PlaylistRole)>> {
        let rows = playlist.users().get().await?;
        Ok(rows.into_iter().map(|row| (row.user_id, row.role)).collect())
    };

    let playlist = Playlist::factory().create().await?;
    let [(owner, PlaylistRole::Owner)] = owners(&playlist).await?[..] else {
        panic!("one owner");
    };
    User::find_or_fail(owner).await?;
    assert!(!playlist.is_smart());

    let user = User::factory().create().await?;
    let users_before = User::query().count().await?;
    let playlist = Playlist::factory().owned_by(&user).smart().create().await?;
    assert_eq!(owners(&playlist).await?, [(user.id, PlaylistRole::Owner)]);
    assert_eq!(User::query().count().await?, users_before);
    assert!(playlist.is_smart());

    Ok(())
}

#[laravel::test]
async fn embeds_show_favorites_unless_told_what_to_embed(_app: Application) -> laravel::Result<()> {
    let embed = Embed::factory().create().await?;
    assert_eq!(
        (embed.embeddable_type, embed.embeddable_id),
        (EmbeddableType::Favorites, None)
    );

    let song = Song::factory().create().await?;
    let embed = Embed::factory().embedding(&song).create().await?;
    assert_eq!(
        (embed.embeddable_type, embed.embeddable_id),
        (EmbeddableType::Playable, Some(song.id.to_string()))
    );

    Ok(())
}

#[laravel::test]
async fn the_seeder_empties_the_media_path(_app: Application) -> laravel::Result<()> {
    Setting::set("media_path", "/music", None).await?;

    app::seeders::database().await?;

    assert_eq!(Setting::get("media_path", None).await?, Some(json!("")));
    assert_eq!(Setting::query().filter(Setting::key.eq("media_path")).count().await?, 1);

    Ok(())
}

/// One of every model, made by its factory, by table, with the factory's other states besides.
async fn create_every_model() -> laravel::Result<Map<String, Value>> {
    let mut keys = Map::new();
    let mut add = |table: &str, key: Value| {
        let entry = keys.entry(table).or_insert_with(|| json!([]));
        entry.as_array_mut().expect("a list of keys").push(key);
    };

    add("users", json!(User::factory().admin().create().await?.id));
    let prospect = User::factory().prospect().create().await?;
    add("users", json!(prospect.id));
    add("users", json!(prospect.invited_by_id));
    add("organizations", json!(Organization::factory().create().await?.id));
    add("settings", json!(Setting::factory().create().await?.id));
    add("passkeys", json!(Passkey::factory().create().await?.id));
    add("licenses", json!(License::factory().create().await?.id));
    add("themes", json!(Theme::factory().create().await?.id));
    add("artists", json!(Artist::factory().create().await?.id));
    add("albums", json!(Album::factory().create().await?.id));
    add("songs", json!(Song::factory().create().await?.id));
    add("songs", json!(Song::factory().as_episode().create().await?.id));
    add("genres", json!(Genre::factory().create().await?.id));
    add("folders", json!(Folder::factory().create().await?.id));
    add(
        "transcodes",
        json!(Transcode::factory().as_preview().create().await?.id),
    );
    add("song_analyses", json!(SongAnalysis::factory().create().await?.song_id));
    add(
        "duplicate_uploads",
        json!(DuplicateUpload::factory().create().await?.id),
    );
    add("playlists", json!(Playlist::factory().smart().create().await?.id));
    add("playlist_folders", json!(PlaylistFolder::factory().create().await?.id));
    add(
        "playlist_collaboration_tokens",
        json!(PlaylistCollaborationToken::factory().create().await?.id),
    );
    add("favorites", json!(Favorite::factory().create().await?.id));
    add("ratings", json!(Rating::factory().create().await?.id));
    add("interactions", json!(Interaction::factory().create().await?.id));
    add("plays", json!(Play::factory().create().await?.id));
    add("queue_states", json!(QueueState::factory().create().await?.id));
    add("podcasts", json!(Podcast::factory().create().await?.id));
    add("radio_stations", json!(RadioStation::factory().create().await?.id));
    add("embeds", json!(Embed::factory().create().await?.id));

    Ok(keys)
}

#[laravel::test]
async fn every_factory_creates_its_model(_app: Application) -> laravel::Result<()> {
    let keys = create_every_model().await?;

    assert_eq!(keys.len(), 25);

    Ok(())
}

/// Rust makes one of every model with its factory, and PHP reads each back through its model and
/// casts. It runs only where PHP and the legacy checkout are.
#[laravel::test]
async fn php_reads_what_the_factories_make(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_factories") else {
        return Ok(());
    };
    let keys = shared.app().scope(async || create_every_model().await).await?;

    let legacy = app::testing::legacy_php().expect("PHP and the legacy checkout");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/php/models.php");
    let output = shared.php(
        &script,
        &[
            legacy.to_str().expect("a UTF-8 path"),
            "export",
            &Value::Object(keys.clone()).to_string(),
        ],
        "",
    );
    let read: Value = serde_json::from_str(&output).expect("models.php prints JSON");

    for (table, table_keys) in &keys {
        let rows = read["rows"][table].as_array().expect("rows of every table");
        assert_eq!(rows.len(), table_keys.as_array().map_or(0, Vec::len), "{table}");
    }
    let row = |table: &str, index: usize| &read["rows"][table][index];
    assert_eq!(
        row("licenses", 0)["key"].as_str().map(str::len),
        Some(36),
        "PHP decrypts the key"
    );
    assert_eq!(
        row("users", 0)["preferences"]["lastfm_session_key"]
            .as_str()
            .map(str::len),
        Some(16)
    );
    assert_eq!(
        row("themes", 0)["properties"]["--font-family"]
            .as_str()
            .map(str::is_empty),
        Some(false)
    );

    let checks = &read["checks"];
    let user = |index: usize| keys["users"][index].to_string();
    assert_eq!(checks["roles"][user(0)], json!(["admin"]));
    assert_eq!(row("users", 1)["invited_by_id"], keys["users"][2]);
    assert_eq!(checks["roles"][user(2)], json!(["admin"]), "the inviter is an admin");
    let song = &checks["songs"][keys["songs"][0].as_str().expect("an ID")];
    assert_eq!(song["album"], row("songs", 0)["album_name"]);
    assert_eq!(song["owner"], row("songs", 0)["owner_id"]);
    let episode = &checks["songs"][keys["songs"][1].as_str().expect("an ID")];
    assert_eq!(episode["podcast"], row("songs", 1)["podcast_id"]);
    let playlist = &checks["playlists"][keys["playlists"][0].as_str().expect("an ID")];
    assert_eq!(playlist["is_smart"], true);
    assert!(playlist["owner"].is_string(), "PHP finds the owner: {playlist}");
    let favorite = keys["favorites"][0].to_string();
    assert_eq!(checks["favoriteables"][favorite], "Song");

    Ok(())
}
