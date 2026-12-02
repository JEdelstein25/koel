//! The library models read and write the rows PHP's models do.
//!
//! Where PHP and the legacy checkout exist, PHP writes rows (including stored values its casts
//! repair) and Rust reads them, and Rust writes rows and PHP reads them. Each side prints every
//! cast field of each row in the same JSON shape, and the two must be equal. Those checks return
//! early in Rust CI, which has no PHP; the other tests here run everywhere.

use std::path::{Path, PathBuf};

use app::enums::{PlayableType, ScanResultType, SongStorageType};
use app::models::{
    Album, Artist, DuplicateUpload, Folder, Genre, ScannedFile, Song, SongAnalysis, Transcode, UlidKey, UuidKey,
};
use app::testing::SharedDatabase;
use app::values::{EpisodeMetadata, EpisodeType, SongStorageMetadata, Transcript};
use laravel::db;
use laravel::model::{create, update};
use laravel::str::Uuid;
use laravel::testing::prelude::*;
use laravel::time::civil::DateTime;
use serde_json::{Value, json};

fn legacy_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/library_models/legacy.php")
}

#[laravel::test]
async fn rust_reads_what_php_wrote(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_library_models_php_wrote") else {
        return Ok(());
    };
    let keys: Value = serde_json::from_str(&shared.php(&legacy_script(), &["write"], ""))?;
    let expected: Value = serde_json::from_str(&shared.php(&legacy_script(), &["read"], &keys.to_string()))?;

    let actual = shared.app().scope(async || read(&keys).await).await?;

    assert_same_views(&expected, &actual);

    // Rust writes an episode's metadata as the same text PHP stored for it.
    let episode = keys["songs"][5].as_str().unwrap().to_owned();
    let (stored, written) = shared
        .app()
        .scope(async || {
            let song = Song::find_or_fail(UuidKey::new(&episode)).await?;
            let stored = db::query!("SELECT episode_metadata FROM songs WHERE id = {episode}")
                .scalar::<String>()
                .await?;
            let value: db::Value<'_> = (&song.episode_metadata).into();
            let written = match value {
                db::Value::Text(text) => text.map(Into::into),
                other => panic!("episode metadata binds as text, not {other:?}"),
            };
            Ok::<_, laravel::Error>((stored, written))
        })
        .await?;
    assert!(stored.as_deref().is_some_and(|text| text.contains("\\/")), "{stored:?}");
    assert_eq!(written, stored);

    Ok(())
}

#[laravel::test]
async fn php_reads_what_rust_wrote(_app: Application) -> laravel::Result<()> {
    let Some(shared) = SharedDatabase::create("koel_library_models_rust_wrote") else {
        return Ok(());
    };
    let rust = shared.app();

    let (keys, actual) = rust
        .scope(async || {
            let keys = write().await?;
            let views = read(&keys).await?;
            Ok::<_, laravel::Error>((keys, views))
        })
        .await?;
    let expected: Value = serde_json::from_str(&shared.php(&legacy_script(), &["read"], &keys.to_string()))?;

    assert_same_views(&expected, &actual);

    Ok(())
}

fn assert_same_views(php: &Value, rust: &Value) {
    for (table, rows) in php.as_object().unwrap() {
        let rust_rows = rust[table].as_array().unwrap();
        assert_eq!(
            rows.as_array().unwrap().len(),
            rust_rows.len(),
            "row count of `{table}`"
        );
        for (php_row, rust_row) in rows.as_array().unwrap().iter().zip(rust_rows) {
            for (field, value) in php_row.as_object().unwrap() {
                assert_eq!(
                    &rust_row[field],
                    value,
                    "`{table}.{field}` of {}: Rust read {}, PHP read {}",
                    php_row["id"]
                        .as_str()
                        .map_or_else(|| php_row.to_string(), str::to_owned),
                    rust_row[field],
                    value
                );
            }
            assert_eq!(php_row, rust_row, "the fields of a row of `{table}`");
        }
    }
}

/// Library rows written through the Rust models, like `legacy.php write`.
async fn write() -> laravel::Result<Value> {
    let owner = db::query!("SELECT MIN(id) FROM users").scalar::<i64>().await?.unwrap();
    let podcast = UuidKey::new(db::query!("SELECT id FROM podcasts").scalar::<String>().await?.unwrap());

    let artist = create!(Artist {
        user_id: owner,
        raw_name: "Sigur R&oacute;s"
    })
    .await?;
    let unnamed = create!(Artist {
        user_id: owner,
        raw_name: ""
    })
    .await?;
    let various = create!(Artist {
        user_id: owner,
        raw_name: Artist::VARIOUS_NAME,
        mbid: "mbid-1"
    })
    .await?;

    let album = create!(Album {
        user_id: owner,
        artist: &artist,
        artist_name: artist.name(),
        raw_name: "Takk &amp; more",
        cover: "cover.with.dots.jpg",
        small_cover: "small.jpg",
        year: 2005,
        description: "An album",
    })
    .await?;
    let unknown = create!(Album {
        user_id: owner,
        artist: &various,
        artist_name: various.name(),
        raw_name: Album::UNKNOWN_NAME,
    })
    .await?;

    let root = create!(Folder {
        path: "__KOEL_UPLOADS_$42__"
    })
    .await?;
    let child = create!(Folder {
        path: "__KOEL_UPLOADS_$42__/Takk",
        parent_id: &root.id
    })
    .await?;
    let plain = create!(Folder {
        path: "Music",
        hash: "explicit-hash"
    })
    .await?;

    let first = create!(Song {
        owner_id: owner,
        artist_id: artist.id.clone(),
        artist_name: artist.name(),
        album_id: album.id.clone(),
        album_name: album.name(),
        folder_id: &child.id,
        raw_title: "The Gl&oacute;s&oacute;li",
        length: 371.5,
        track: 2,
        disc: 1,
        year: 2005,
        raw_lyrics: "[00:01.00]First<br>second<BR />third <b>bold</b> a < b <!-- note --> end",
        path: "/music/Takk/02 Glósóli.flac",
        mtime: 1_700_000_000_i64,
        hash: "hash-1",
        file_size: 12_345_678_i64,
        mime_type: "audio/flac",
        is_public: true,
        mbid: "recording-mbid",
        track_label: "A2",
    })
    .await?;
    let untitled = create!(Song {
        owner_id: owner,
        artist_id: artist.id.clone(),
        album_id: album.id.clone(),
        raw_title: "",
        title_sort: "Tagged Sort",
        length: 10.0,
        raw_lyrics: "0",
        path: "s3://bucket/some/key.v2.mp3",
        storage: SongStorageType::S3,
        mtime: 1_i64,
    })
    .await?;
    let mut others = Vec::new();
    for (title, path, storage) in [
        ("Dropbox file", "dropbox://folder/file.m4a", SongStorageType::Dropbox),
        ("Sftp file", "sftp://srv/a.mp3", SongStorageType::Sftp),
        ("WebDAV file", "webdav://dav/a.mp3", SongStorageType::WebDav),
        ("Malformed S3", "s3://bucket-without-key", SongStorageType::S3Lambda),
    ] {
        others.push(
            create!(Song {
                owner_id: owner,
                raw_title: title,
                length: 3.0,
                raw_lyrics: "",
                path,
                storage,
                mtime: 2_i64,
            })
            .await?,
        );
    }
    let metadata = EpisodeMetadata {
        link: Some("https://example.com/episode".into()),
        pub_date: Some("Fri, 05 Jan 2024 10:00:00 +0000".into()),
        description: Some("Episode description".into()),
        duration: Some(3723),
        image: Some("https://example.com/e.jpg".into()),
        explicit: Some(true),
        transcripts: vec![Transcript {
            url: "https://example.com/t.vtt".into(),
            kind: "text/vtt".into(),
            language: Some("en".into()),
            rel: None,
        }],
        episode: Some(12),
        season: Some(3),
        kind: Some(EpisodeType::Bonus),
        block: Some(true),
    };
    let episode = create!(Song {
        podcast_id: podcast,
        raw_title: "An episode",
        length: 1800.0,
        raw_lyrics: "",
        path: "https://example.com/episode.mp3",
        mtime: 5_i64,
        episode_guid: "guid-1",
        episode_metadata: metadata,
    })
    .await?;

    let rock = create!(Genre { name: "Rock" }).await?;
    let ambient = create!(Genre {
        name: "Ambient",
        public_id: "01jgenrepublicid0000000000"
    })
    .await?;
    first.genres().attach(&[rock.id, ambient.id]).await?;

    create!(SongAnalysis {
        song_id: &first.id,
        loudness: -9.5,
        true_peak: 0.0,
        waveform: json!([0.0, 0.25, 1.0, 0.125]),
    })
    .await?;
    let transcode = create!(Transcode {
        song_id: &first.id,
        location: "/transcodes/128/x.m4a",
        bit_rate: 128,
        hash: "transcode-hash",
        file_size: 1_000_i64,
    })
    .await?;
    let preview = create!(Transcode {
        song_id: &first.id,
        location: "/transcodes/preview.m4a",
        bit_rate: 128,
        hash: "preview-hash",
        is_preview: true,
    })
    .await?;

    let success = create!(ScannedFile {
        scan_id: "scan-1",
        path: "/music/a.mp3",
        path_hash: app::helpers::simple_hash(Some("/music/a.mp3")),
        kind: ScanResultType::Success,
        created: app::models::now(),
    })
    .await?;
    let error = create!(ScannedFile {
        scan_id: "scan-1",
        path: "/music/b.mp3",
        path_hash: app::helpers::simple_hash(Some("/music/b.mp3")),
        kind: ScanResultType::Error,
        error: "Broken file",
    })
    .await?;

    let duplicate = create!(DuplicateUpload {
        user_id: owner,
        existing_song_id: &first.id,
        file_name: "dupe.flac",
        location: "/uploads/dupe.flac",
        storage: SongStorageType::S3Lambda,
    })
    .await?;
    let local = create!(DuplicateUpload {
        user_id: owner,
        location: "/uploads/local.flac",
        storage: SongStorageType::Local,
    })
    .await?;

    let mut songs = vec![first.id.clone(), untitled.id];
    songs.extend(others.iter().map(|song| song.id.clone()));
    songs.push(episode.id);

    Ok(json!({
        "songs": songs,
        "albums": [album.id, unknown.id],
        "artists": [artist.id, unnamed.id, various.id],
        "genres": [rock.id, ambient.id],
        "folders": [root.id, child.id, plain.id],
        "scanned_files": [success.id, error.id],
        "song_analyses": [first.id],
        "transcodes": [transcode.id, preview.id],
        "duplicate_uploads": [duplicate.id, local.id],
    }))
}

/// Each row named in `keys`, as `legacy.php read` prints it.
async fn read(keys: &Value) -> laravel::Result<Value> {
    let ids = |table: &str| keys[table].as_array().unwrap().clone();
    let uuid = |value: &Value| UuidKey::new(value.as_str().unwrap());
    let ulid = |value: &Value| UlidKey::new(value.as_str().unwrap());

    let mut songs = Vec::new();
    for id in ids("songs") {
        let song = Song::query()
            .with((
                Song::artist,
                Song::album,
                Song::folder,
                Song::genres,
                Song::analysis,
                Song::preview,
            ))
            .find_or_fail(uuid(&id))
            .await?;
        songs.push(song_view(&song));
    }

    let mut albums = Vec::new();
    for id in ids("albums") {
        let album = Album::query().with(Album::artist).find_or_fail(ulid(&id)).await?;
        let mut song_ids = album.songs().pluck(Song::id).await?;
        song_ids.sort();
        albums.push(json!({
            "id": album.id,
            "user_id": album.user_id,
            "artist_id": album.artist_id,
            "artist_name": album.artist_name,
            "name": album.name(),
            "cover": album.cover,
            "small_cover": album.small_cover,
            "year": album.year,
            "mbid": album.mbid,
            "description": album.description,
            "created_at": time(album.created),
            "updated_at": time(album.updated),
            "thumbnail": album.thumbnail(),
            "is_unknown": album.is_unknown(),
            "artist": album.artist.as_ref().map(|artist| &artist.id),
            "song_ids": song_ids,
        }));
    }

    let mut artists = Vec::new();
    for id in ids("artists") {
        let artist = Artist::find_or_fail(ulid(&id)).await?;
        let mut album_ids = artist.albums().pluck(Album::id).await?;
        album_ids.sort();
        artists.push(json!({
            "id": artist.id,
            "user_id": artist.user_id,
            "name": artist.name(),
            "image": artist.image,
            "mbid": artist.mbid,
            "description": artist.description,
            "created_at": time(artist.created),
            "updated_at": time(artist.updated),
            "is_unknown": artist.is_unknown(),
            "is_various": artist.is_various(),
            "is_standard": artist.is_standard(),
            "album_ids": album_ids,
        }));
    }

    let mut genres = Vec::new();
    for id in ids("genres") {
        let genre = Genre::find_or_fail(id.as_i64().unwrap()).await?;
        let mut song_ids = genre.songs().pluck(Song::id).await?;
        song_ids.sort();
        genres.push(json!({
            "id": genre.id,
            "public_id": genre.public_id,
            "name": genre.name,
            "song_ids": song_ids,
        }));
    }

    let mut folders = Vec::new();
    for id in ids("folders") {
        let folder = Folder::find_or_fail(uuid(&id)).await?;
        let subfolder_ids = folder.subfolders().order_by(Folder::path).pluck(Folder::id).await?;
        folders.push(json!({
            "id": folder.id,
            "parent_id": folder.parent_id,
            "path": folder.path,
            "hash": folder.hash,
            "name": folder.name(),
            "is_uploads_folder": folder.is_uploads_folder(),
            "uploader_id": folder.uploader_id(),
            "subfolder_ids": subfolder_ids,
        }));
    }

    let mut scanned_files = Vec::new();
    for id in ids("scanned_files") {
        let file = ScannedFile::find_or_fail(id.as_i64().unwrap()).await?;
        scanned_files.push(json!({
            "id": file.id,
            "scan_id": file.scan_id,
            "path": file.path,
            "path_hash": file.path_hash,
            "type": file.kind,
            "error": file.error,
            "created_at": time(file.created),
        }));
    }

    let mut analyses = Vec::new();
    for id in ids("song_analyses") {
        let analysis = SongAnalysis::query()
            .with(SongAnalysis::song)
            .find_or_fail(uuid(&id))
            .await?;
        analyses.push(json!({
            "song_id": analysis.song_id,
            "loudness": analysis.loudness,
            "true_peak": analysis.true_peak,
            "waveform": analysis.waveform,
            "created_at": time(analysis.created),
            "updated_at": time(analysis.updated),
            "song": &analysis.song.id,
        }));
    }

    let mut transcodes = Vec::new();
    for id in ids("transcodes") {
        let transcode = Transcode::query().with(Transcode::song).find_or_fail(uuid(&id)).await?;
        transcodes.push(json!({
            "id": transcode.id,
            "song_id": transcode.song_id,
            "location": transcode.location,
            "bit_rate": transcode.bit_rate,
            "hash": transcode.hash,
            "is_preview": transcode.is_preview,
            "file_size": transcode.file_size,
            "created_at": time(transcode.created),
            "updated_at": time(transcode.updated),
            "song": &transcode.song.id,
        }));
    }

    let mut uploads = Vec::new();
    for id in ids("duplicate_uploads") {
        let upload = DuplicateUpload::query()
            .with(DuplicateUpload::existing_song)
            .find_or_fail(id.as_str().unwrap().parse::<Uuid>()?)
            .await?;
        uploads.push(json!({
            "id": upload.id,
            "user_id": upload.user_id,
            "existing_song_id": upload.existing_song_id,
            "file_name": upload.file_name,
            "location": upload.location,
            "storage": upload.storage.value(),
            "created_at": time(upload.created),
            "updated_at": time(upload.updated),
            "existing_song": upload.existing_song.as_ref().map(|song| &song.id),
        }));
    }

    Ok(json!({
        "songs": songs,
        "albums": albums,
        "artists": artists,
        "genres": genres,
        "folders": folders,
        "scanned_files": scanned_files,
        "song_analyses": analyses,
        "transcodes": transcodes,
        "duplicate_uploads": uploads,
    }))
}

fn song_view(song: &Song) -> Value {
    let metadata = song.storage_metadata();
    let (kind, bucket) = match &metadata {
        SongStorageMetadata::Local { .. } => ("LocalMetadata", None),
        SongStorageMetadata::S3 { bucket, .. } => ("S3CompatibleMetadata", Some(bucket)),
        SongStorageMetadata::S3Lambda { bucket, .. } => ("S3LambdaMetadata", Some(bucket)),
        SongStorageMetadata::Dropbox { .. } => ("DropboxMetadata", None),
        SongStorageMetadata::Sftp { .. } => ("SftpMetadata", None),
        SongStorageMetadata::WebDav { .. } => ("WebDAVMetadata", None),
    };
    let mut genre_ids: Vec<i64> = song.genres.iter().map(|genre| genre.id).collect();
    genre_ids.sort_unstable();

    json!({
        "id": song.id,
        "owner_id": song.owner_id,
        "artist_id": song.artist_id,
        "artist_name": song.artist_name,
        "album_id": song.album_id,
        "album_name": song.album_name,
        "folder_id": song.folder_id,
        "podcast_id": song.podcast_id,
        "title": song.title(),
        "title_sort": song.title_sort,
        "length": song.length,
        "track": song.track,
        "track_label": song.track_label,
        "disc": song.disc,
        "year": song.year,
        "lyrics": song.lyrics(),
        "path": song.path,
        "path_hash": song.path_hash,
        "mtime": song.mtime,
        "hash": song.hash,
        "file_size": song.file_size,
        "mime_type": song.mime_type,
        "storage": song.storage.value(),
        "is_public": song.is_public,
        "mbid": song.mbid,
        "episode_guid": song.episode_guid,
        "episode_metadata": song.episode_metadata,
        "created_at": time(song.created),
        "updated_at": time(song.updated),
        "type": song.playable_type(),
        "storage_metadata": { "kind": kind, "path": metadata.path(), "bucket": bucket },
        "is_stored_on_cloud": song.is_stored_on_cloud(),
        "genre": song.genre(),
        "genre_ids": genre_ids,
        "artist": song.artist.as_ref().map(|artist| &artist.id),
        "album": song.album.as_ref().map(|album| &album.id),
        "folder": song.folder.as_ref().map(|folder| &folder.id),
        "analysis": song.analysis.as_ref().map(|analysis| &analysis.song_id),
        "preview": song.preview.as_ref().map(|preview| &preview.id),
    })
}

fn time(value: Option<DateTime>) -> Option<String> {
    value.map(|value| value.strftime("%Y-%m-%d %H:%M:%S").to_string())
}

async fn new_song(title: &str, path: &str) -> laravel::Result<Song> {
    create!(Song {
        raw_title: title,
        length: 1.0,
        raw_lyrics: "",
        path,
        mtime: 1_i64,
    })
    .await
}

#[laravel::test]
async fn writing_a_song_keeps_its_path_hash_and_sort_title(_app: Application) -> laravel::Result<()> {
    let mut song = new_song("The Song &amp; Dance", "/music/a.mp3").await?;

    assert_eq!(song.raw_title, "The Song & Dance");
    assert_eq!(song.title_sort, "Song & Dance, The");
    assert_eq!(song.path_hash, Some(app::helpers::simple_hash(Some("/music/a.mp3"))));
    assert!(song.created.is_some() && song.created == song.updated);
    assert_eq!(song.created.unwrap().subsec_nanosecond(), 0);
    assert_eq!(song.storage, SongStorageType::Local);
    assert_eq!(song.episode_metadata, EpisodeMetadata::default());
    assert_eq!(song.playable_type(), PlayableType::Song);

    update!(song {
        path: "/music/b.mp3",
        raw_title: "A New Title"
    })
    .await?;
    let song = Song::find_or_fail(song.id).await?;

    assert_eq!(song.path_hash, Some(app::helpers::simple_hash(Some("/music/b.mp3"))));
    assert_eq!(song.title_sort, "New Title, A");

    Ok(())
}

#[laravel::test]
async fn a_sort_title_from_a_tag_survives_a_new_title(_app: Application) -> laravel::Result<()> {
    let mut tagged = create!(Song {
        raw_title: "The Song",
        title_sort: "Tagged",
        length: 1.0,
        raw_lyrics: "",
        path: "/a.mp3",
        mtime: 1_i64,
    })
    .await?;
    let mut untagged = new_song("The Song", "/b.mp3").await?;

    update!(tagged { raw_title: "Other" }).await?;
    update!(untagged { raw_title: "Other" }).await?;

    assert_eq!(Song::find_or_fail(tagged.id).await?.title_sort, "Tagged");
    assert_eq!(Song::find_or_fail(untagged.id).await?.title_sort, "Other");

    Ok(())
}

#[laravel::test]
async fn stored_values_read_through_the_song_casts(_app: Application) -> laravel::Result<()> {
    let song = new_song("", "/music/Takk/02 Glósóli.v2.flac").await?;
    let id = song.id.clone();
    let metadata = r#"{"pub_date": "Mon, 31 Feb 2024 25:00:00 +02:00", "duration": "1:30", "explicit": "0", "block": "Yes", "episode": "7abc"}"#;
    db::query!(
        "UPDATE songs SET storage = 'bogus', lyrics = 'one<br/>two <i>it</i> a < b', episode_metadata = {metadata} WHERE id = {id}"
    )
    .update()
    .await?;

    let song = Song::find_or_fail(song.id).await?;

    assert_eq!(song.title(), "02 Glósóli.v2");
    assert_eq!(song.storage, SongStorageType::Local);
    assert_eq!(song.lyrics(), "one\ntwo it a < b");
    assert_eq!(
        song.episode_metadata,
        EpisodeMetadata {
            pub_date: Some("Mon, 04 Mar 2024 01:00:00 +0200".into()),
            duration: Some(90),
            explicit: Some(false),
            block: Some(true),
            episode: Some(7),
            ..EpisodeMetadata::default()
        }
    );

    let metadata = r#"{"duration": "abc", "link": "dropped with the rest"}"#;
    db::query!("UPDATE songs SET episode_metadata = {metadata} WHERE id = {id}")
        .update()
        .await?;
    let song = Song::find_or_fail(song.id).await?;
    assert_eq!(song.episode_metadata, EpisodeMetadata::default());

    Ok(())
}

#[laravel::test(app = app::testing::php_final_fixture)]
async fn library_keys_are_generated_as_php_generates_them(_app: Application) -> laravel::Result<()> {
    let owner = db::query!("SELECT MIN(id) FROM users").scalar::<i64>().await?.unwrap();
    let artist = create!(Artist {
        user_id: owner,
        raw_name: ""
    })
    .await?;
    let album = create!(Album {
        user_id: owner,
        artist: &artist,
        raw_name: "Album"
    })
    .await?;
    let genre = create!(Genre { name: "Jazz" }).await?;
    let folder = create!(Folder { path: "Music/Jazz" }).await?;
    let uuid_v7 = |id: &UuidKey| id.as_str().parse::<Uuid>().is_ok_and(|id| id.get_version_num() == 7);

    for id in [artist.id.as_str(), album.id.as_str(), genre.public_id.as_str()] {
        assert_eq!(id.len(), 26);
        assert_eq!(id, id.to_lowercase());
    }
    assert_eq!(artist.name(), Artist::UNKNOWN_NAME);
    assert_eq!(folder.hash, Some(app::helpers::simple_hash(Some("Music/Jazz"))));
    assert_eq!(folder.name(), "Jazz");
    assert!(uuid_v7(&folder.id));
    assert!(uuid_v7(&new_song("A", "/a.mp3").await?.id));
    assert_eq!(
        Album::query()
            .with(Album::artist)
            .find_or_fail(album.id.clone())
            .await?
            .artist
            .as_ref()
            .map(|artist| artist.id.clone()),
        Some(artist.id)
    );

    Ok(())
}
