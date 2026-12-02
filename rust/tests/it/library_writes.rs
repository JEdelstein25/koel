//! The rules PHP's library observers keep, kept by Rust writes (`app::models::library_writes`):
//! renames copied into songs' and albums' denormalized names, and a new cover dropping the small
//! cover. The song, folder and genre rules are in tests/library_models.rs. The last test makes the
//! same writes through PHP and Rust and compares the rows.

use std::path::{Path, PathBuf};

use app::models::{Album, Artist, Song};
use app::testing::SharedDatabase;
use laravel::db;
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use serde_json::Value;

struct Library {
    artist: Artist,
    other: Artist,
    album: Album,
    second: Album,
}

/// The artists and albums both sides of the comparison start from, owned by the first user, with
/// a cover set past the model, as PHP's test does.
async fn library() -> laravel::Result<Library> {
    let owner = db::query!("SELECT MIN(id) FROM users")
        .scalar::<Option<i64>>()
        .await?
        .flatten();
    let artist = create!(Artist {
        user_id: owner,
        raw_name: "The Lw Artist"
    })
    .await?;
    let other = create!(Artist {
        user_id: owner,
        raw_name: "Lw Other Artist"
    })
    .await?;
    let album = create!(Album {
        user_id: owner,
        artist: &artist,
        artist_name: artist.raw_name.clone(),
        raw_name: "Lw Album",
    })
    .await?;
    let id = album.id.clone();
    db::query!("UPDATE albums SET cover = 'lw-cover.jpg', small_cover = 'lw-small.jpg' WHERE id = {id}")
        .update()
        .await?;
    let album = Album::find_or_fail(id).await?;
    let second = create!(Album {
        user_id: owner,
        artist: &artist,
        artist_name: artist.raw_name.clone(),
        raw_name: "Lw Second Album",
    })
    .await?;

    Ok(Library {
        artist,
        other,
        album,
        second,
    })
}

async fn song(artist: &Artist, album: Option<&Album>, title: &str, path: &str) -> laravel::Result<Song> {
    let song = create!(Song {
        owner_id: artist.user_id,
        artist: artist,
        artist_name: artist.raw_name.clone(),
        raw_title: title,
        length: 1.0,
        raw_lyrics: "",
        path,
        mtime: 1_i64,
    })
    .await?;
    let Some(album) = album else {
        return Ok(song);
    };
    let mut song = song;
    update!(song {
        album_id: Some(album.id.clone()),
        album_name: Some(album.raw_name.clone()),
    })
    .await?;

    Ok(song)
}

#[laravel::test(app = app::testing::php_final_fixture)]
async fn an_album_rename_is_copied_to_its_songs(_app: Application) -> laravel::Result<()> {
    let Library {
        artist,
        mut album,
        second,
        ..
    } = library().await?;
    let on_album = song(&artist, Some(&album), "One", "/lw/1.mp3").await?;
    let on_second = song(&artist, Some(&second), "Two", "/lw/2.mp3").await?;
    db::query!("UPDATE songs SET updated_at = NULL").update().await?;

    update!(album { year: 2001 }).await?;
    assert_eq!(Song::find_or_fail(on_album.id.clone()).await?.updated, None);

    update!(album {
        raw_name: "Lw Renamed Album"
    })
    .await?;

    let renamed = Song::find_or_fail(on_album.id.clone()).await?;
    assert_eq!(renamed.album_name.as_deref(), Some("Lw Renamed Album"));
    assert!(
        renamed.updated.is_some(),
        "the songs update touches updated_at, as Eloquent's does"
    );
    let untouched = Song::find_or_fail(on_second.id).await?;
    assert_eq!(untouched.album_name.as_deref(), Some("Lw Second Album"));
    assert_eq!(untouched.updated, None);

    // A quiet save runs no observers in PHP, and no event listeners here.
    update!(album { raw_name: "Lw Quiet" }).quietly().await?;
    assert_eq!(
        Song::find_or_fail(on_album.id).await?.album_name.as_deref(),
        Some("Lw Renamed Album")
    );

    Ok(())
}

#[laravel::test(app = app::testing::php_final_fixture)]
async fn an_artist_rename_is_copied_to_its_songs_and_albums(_app: Application) -> laravel::Result<()> {
    let Library {
        mut artist,
        mut other,
        album,
        second,
    } = library().await?;
    let by_artist = song(&artist, Some(&album), "One", "/lw/1.mp3").await?;
    let by_other = song(&other, None, "Two", "/lw/2.mp3").await?;

    update!(artist {
        raw_name: "The Lw Renamed Artist"
    })
    .await?;
    update!(other {
        description: Some("Not renamed".to_owned())
    })
    .await?;

    assert_eq!(
        Song::find_or_fail(by_artist.id).await?.artist_name.as_deref(),
        Some("The Lw Renamed Artist")
    );
    for album in [album, second] {
        assert_eq!(
            Album::find_or_fail(album.id).await?.artist_name.as_deref(),
            Some("The Lw Renamed Artist")
        );
    }
    assert_eq!(
        Song::find_or_fail(by_other.id).await?.artist_name.as_deref(),
        Some("Lw Other Artist")
    );

    Ok(())
}

#[laravel::test(app = app::testing::php_final_fixture)]
async fn a_new_album_cover_drops_the_small_cover(_app: Application) -> laravel::Result<()> {
    let Library { mut album, .. } = library().await?;

    update!(album {
        raw_name: "Lw Same Cover"
    })
    .await?;
    assert_eq!(album.small_cover.as_deref(), Some("lw-small.jpg"));

    update!(album {
        cover: Some("lw-new-cover.jpg".to_owned())
    })
    .await?;
    let album = Album::find_or_fail(album.id).await?;
    assert_eq!(album.cover.as_deref(), Some("lw-new-cover.jpg"));
    assert_eq!(album.small_cover, None);

    Ok(())
}

fn legacy_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/library_writes/legacy.php")
}

#[laravel::test]
async fn php_and_rust_writes_leave_the_same_rows(_app: Application) -> laravel::Result<()> {
    let (Some(php), Some(rust)) = (
        SharedDatabase::create("koel_library_writes_php"),
        SharedDatabase::create("koel_library_writes_rust"),
    ) else {
        return Ok(());
    };
    let script = legacy_script();

    // A PHP script that throws prints nothing, so its output must parse.
    let _: Value = serde_json::from_str(&php.php(&script, &["write"], ""))?;
    let expected: Value = serde_json::from_str(&php.php(&script, &["dump"], ""))?;

    rust.app()
        .scope(async || {
            let Library {
                mut artist,
                mut other,
                mut album,
                second,
            } = library().await?;
            let mut untagged = song(&artist, Some(&album), "The Song &amp; Dance", "/lw/a.mp3").await?;
            let mut tagged = create!(Song {
                owner_id: artist.user_id,
                artist: &artist,
                artist_name: artist.raw_name.clone(),
                album: &album,
                album_name: album.raw_name.clone(),
                raw_title: "The Tagged",
                title_sort: "Tagged, Sort",
                length: 1.0,
                raw_lyrics: "",
                path: "/lw/b.mp3",
                mtime: 1_i64,
            })
            .await?;
            let mut untitled = song(&artist, Some(&album), "", "/lw/El Niño.flac").await?;
            let mut explicit = song(&artist, Some(&second), "An Edit", "/lw/d.mp3").await?;
            song(&other, None, "Los Lobos", "/lw/e.mp3").await?;

            update!(untagged {
                raw_title: "A New Title",
                path: "/lw/a2.mp3",
            })
            .await?;
            update!(tagged {
                raw_title: "Other Title"
            })
            .await?;
            update!(untitled { raw_title: "The Title" }).await?;
            update!(explicit {
                raw_title: "Another Edit",
                title_sort: "Explicit",
            })
            .await?;

            update!(album {
                raw_name: "Lw Renamed Album"
            })
            .await?;
            update!(album {
                cover: Some("lw-new-cover.jpg".to_owned())
            })
            .await?;
            update!(artist {
                raw_name: "The Lw Renamed Artist"
            })
            .await?;
            update!(other {
                description: Some("Not renamed".to_owned())
            })
            .await?;

            create!(app::models::Folder { path: "lw/Jazz" }).await?;
            create!(app::models::Folder {
                path: "lw/Rock",
                hash: "explicit-hash"
            })
            .await?;
            create!(app::models::Genre { name: "Lw Jazz" }).await?;

            Ok::<_, laravel::Error>(())
        })
        .await?;
    let actual: Value = serde_json::from_str(&rust.php(&script, &["dump"], ""))?;

    assert_eq!(actual, expected);
    assert_eq!(expected["songs"].as_array().map(Vec::len), Some(5));

    Ok(())
}
