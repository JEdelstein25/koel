//! `services::personal_data::delete_personal_data_for_user`: section #6's part of deleting a user
//! (#232), against the rows and files it must leave, and against PHP's delete on a copy of the
//! same database.

use std::path::{Path, PathBuf};

use app::helpers::cache_key;
use app::models::*;
use app::services::personal_data::delete_personal_data_for_user;
use app::testing::SharedDatabase;
use laravel::db::{self, col};
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::{cache, storage};
use serde_json::Value;

/// The rows of `table` whose `column` is `value`.
async fn count(table: &str, column: &str, value: impl Into<db::Value<'static>>) -> u64 {
    db::table(table).filter(col(column).eq(value)).count().await.unwrap()
}

#[laravel::test]
async fn deleting_a_user_takes_their_playlists_and_listening_data(_app: Application) -> laravel::Result<()> {
    let disk = storage::fake("images")?;
    let gone = User::factory().create().await?;
    let keeper = User::factory().create().await?;
    let songs = Song::factory().count(3).create().await?;

    // Their playlists: one with a cover in a folder, a smart one, and one of the keeper's that
    // they collaborate on and added a song to.
    let owned = Playlist::factory().owned_by(&gone).create().await?;
    let cover = owned.cover.clone().expect("the factory sets a cover");
    disk.put(&cover, "cover").await?;
    create!(PlaylistUser {
        user_id: keeper.id,
        playlist: &owned,
        role: PlaylistRole::Collaborator,
    })
    .await?;
    create!(PlaylistSong {
        playlist: &owned,
        song_id: &songs[0].id,
        user_id: gone.id,
    })
    .await?;
    create!(PlaylistCollaborationToken {
        playlist: &owned,
        token: laravel::str::uuid().to_string(),
    })
    .await?;
    let folder = create!(PlaylistFolder::factory() { user_id: gone.id }).await?;
    folder.playlists().attach(&owned).await?;
    let smart = Playlist::factory().smart().owned_by(&gone).create().await?;

    let kept = Playlist::factory().owned_by(&keeper).create().await?;
    let kept_cover = kept.cover.clone().expect("the factory sets a cover");
    disk.put(&kept_cover, "cover").await?;
    create!(PlaylistUser {
        user_id: gone.id,
        playlist: &kept,
        role: PlaylistRole::Collaborator,
    })
    .await?;
    for (position, (song, user)) in [(&songs[0], &keeper), (&songs[1], &gone), (&songs[2], &keeper)]
        .into_iter()
        .enumerate()
    {
        create!(PlaylistSong {
            playlist: &kept,
            song_id: &song.id,
            user_id: user.id,
            position: i64::try_from(position)?,
        })
        .await?;
    }

    for user in [&gone, &keeper] {
        create!(Favorite::factory() {
            user_id: user.id,
            favoriteable_id: songs[0].id.to_string(),
        })
        .await?;
        create!(Rating::factory() {
            user_id: user.id,
            rateable_id: songs[0].id.to_string(),
        })
        .await?;
        create!(Play::factory() { user_id: user.id, song: &songs[0] }).await?;
        create!(Interaction::factory() { user_id: user.id, song: &songs[0] }).await?;
        create!(HiddenSong {
            user_id: user.id,
            song_id: &songs[2].id,
        })
        .await?;
        create!(QueueState::factory() { user_id: user.id }).await?;
    }

    // A theme with a background image and its thumbnail, and one without an image.
    let properties = ThemeProperties {
        bg_image: "theme-bg.webp".into(),
        ..ThemeProperties::default()
    };
    create!(Theme::factory() {
        user_id: gone.id,
        thumbnail: "theme-bg_thumb.webp",
        properties: properties.to_column(),
    })
    .await?;
    create!(Theme::factory() { user_id: gone.id }).await?;
    disk.put("theme-bg.webp", "bg").await?;
    disk.put("theme-bg_thumb.webp", "thumb").await?;

    let plays_changed = cache_key(&[&"plays changed at", &gone.id]);
    let statistics = cache_key(&[&"listening statistics", &gone.id, &"week"]);
    let keepers_statistics = cache_key(&[&"listening statistics", &keeper.id, &"week"]);
    for key in [&plays_changed, &statistics, &keepers_statistics] {
        cache::put(key, 1, std::time::Duration::from_secs(3600)).await?;
    }

    db::transaction(async |_| {
        delete_personal_data_for_user(&gone).await?;
        gone.clone().delete().await
    })
    .await?;

    assert!(User::find(gone.id).await?.is_none());
    for table in [
        "playlist_user",
        "playlist_song",
        "playlist_folders",
        "favorites",
        "ratings",
        "plays",
        "interactions",
        "hidden_songs",
        "queue_states",
        "themes",
    ] {
        assert_eq!(
            count(table, "user_id", gone.id).await,
            0,
            "{table} keeps the user's rows"
        );
    }
    for playlist in [&owned, &smart] {
        assert!(Playlist::find(playlist.id.clone()).await?.is_none());
        for table in [
            "playlist_user",
            "playlist_song",
            "playlist_collaboration_tokens",
            "playlist_playlist_folder",
        ] {
            assert_eq!(
                count(table, "playlist_id", playlist.id.to_string()).await,
                0,
                "{table} keeps a deleted playlist's rows"
            );
        }
    }
    disk.assert_missing(&cover).await;
    disk.assert_missing("theme-bg.webp").await;
    disk.assert_missing("theme-bg_thumb.webp").await;
    assert!(!cache::has(&plays_changed).await?);
    assert!(!cache::has(&statistics).await?);

    // The keeper's playlist keeps its cover and the songs the keeper added, and the keeper keeps
    // everything of their own.
    disk.assert_exists(&kept_cover).await;
    let kept_songs: Vec<String> = db::table("playlist_song")
        .filter(col("playlist_id").eq(kept.id.to_string()))
        .order_by("position")
        .pluck("song_id")
        .await?;
    assert_eq!(kept_songs, [songs[0].id.to_string(), songs[2].id.to_string()]);
    let kept_users: Vec<i64> = db::table("playlist_user")
        .filter(col("playlist_id").eq(kept.id.to_string()))
        .pluck("user_id")
        .await?;
    assert_eq!(kept_users, [keeper.id]);
    for table in [
        "favorites",
        "ratings",
        "plays",
        "interactions",
        "hidden_songs",
        "queue_states",
    ] {
        assert_eq!(
            count(table, "user_id", keeper.id).await,
            1,
            "{table} lost the keeper's row"
        );
    }
    assert!(cache::has(&keepers_statistics).await?);

    Ok(())
}

fn legacy_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/php/user_deletion.php")
}

/// Seeds gone@ and keeper@ on the copy (gone@ with favorites or without) and returns gone@'s id.
fn seed(shared: &SharedDatabase, favorites: bool) -> laravel::Result<i64> {
    let ids: Value =
        serde_json::from_str(&shared.php(&legacy_script(), &["seed", if favorites { "1" } else { "0" }], ""))?;

    Ok(ids["gone"].as_i64().expect("gone@'s id"))
}

fn php_delete(shared: &SharedDatabase, id: i64) -> laravel::Result<Value> {
    Ok(
        serde_json::from_str::<Value>(&shared.php(&legacy_script(), &["delete", &id.to_string()], ""))?["error"]
            .clone(),
    )
}

async fn rust_delete(shared: &SharedDatabase, id: i64) -> laravel::Result<()> {
    shared
        .app()
        .scope(async || {
            let user = User::find_or_fail(id).await?;
            db::transaction(async |_| {
                delete_personal_data_for_user(&user).await?;
                user.clone().delete().await
            })
            .await
        })
        .await
}

fn dump(shared: &SharedDatabase) -> laravel::Result<Value> {
    Ok(serde_json::from_str(&shared.php(&legacy_script(), &["dump"], ""))?)
}

#[laravel::test]
async fn php_and_rust_leave_the_same_rows(_app: Application) -> laravel::Result<()> {
    let databases = ["php", "rust", "php_favorites", "rust_favorites"]
        .map(|name| SharedDatabase::create(&format!("koel_user_deletion_{name}")));
    let [Some(php), Some(rust), Some(php_favorites), Some(rust_favorites)] = databases else {
        return Ok(());
    };

    // Without favorites, both delete the user and leave the same rows.
    let id = seed(&php, false)?;
    assert_eq!(seed(&rust, false)?, id);
    assert_eq!(php_delete(&php, id)?, Value::Null);
    rust_delete(&rust, id).await?;
    let expected = dump(&php)?;
    assert_eq!(dump(&rust)?, expected);
    assert!(
        expected["users"]
            .as_array()
            .unwrap()
            .iter()
            .all(|user| user["email"] != "gone@koel.test")
    );

    // With favorites, PHP's delete fails on favorites_user_id_foreign and keeps the user; Rust's
    // succeeds and leaves what PHP leaves for a user without favorites (Jesse's approved fix).
    let id = seed(&php_favorites, true)?;
    assert_eq!(seed(&rust_favorites, true)?, id);
    let error = php_delete(&php_favorites, id)?;
    let error = error.as_str().expect("PHP's delete fails");
    assert!(
        error.contains("favorites") || error.contains("FOREIGN KEY constraint failed"),
        "{error}"
    );
    assert!(
        dump(&php_favorites)?["users"]
            .as_array()
            .unwrap()
            .iter()
            .any(|user| user["email"] == "gone@koel.test")
    );
    rust_delete(&rust_favorites, id).await?;
    assert_eq!(dump(&rust_favorites)?, expected);

    Ok(())
}
