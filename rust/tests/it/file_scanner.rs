//! Ports of tests/Integration/Services/Scanners/FileScannerTest.php and
//! tests/Unit/Values/Scanning/ScanInformationTest.php, plus the getID3 behavior the scan parity
//! check found (expected values recorded from PHP's FileScanner on the fixtures in
//! tests/fixtures/audio). The PHP tests' songs stay in the repository's tests/songs, which the
//! cutover must keep or move.

use std::fs;
use std::path::{Path, PathBuf};

use app::media::scanning::tags::{FileScanner, ScanInformation, UnreadableMediaFile, VARIOUS_ARTISTS, file_hash};
use serde_json::{Value, json};

fn song(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tests/songs")
        .join(name)
        .canonicalize()
        .unwrap()
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/audio")
        .join(name)
}

fn scan(path: &Path) -> Result<ScanInformation, UnreadableMediaFile> {
    FileScanner::default().scan(path, None)
}

fn mtime(path: &Path) -> i64 {
    app::helpers::get_mtime(path)
}

fn from_info(info: Value, path: &Path) -> ScanInformation {
    ScanInformation::from_get_id3_info(&info, &[], path, None)
}

#[laravel::test]
async fn get_file_info() {
    let path = song("full.mp3");
    let info = scan(&path).unwrap();

    assert_eq!(info.artist_name, "Koel");
    assert_eq!(info.album_name, "Koel Testing Vol. 1");
    assert_eq!(info.title, "Amet");
    assert_eq!(info.track, 5);
    assert_eq!(info.disc, 3);
    assert_eq!(info.lyrics, "Foo\rbar");
    let cover = info.cover.unwrap();
    assert_eq!(
        cover.data,
        fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/cover.png")).unwrap()
    );
    assert_eq!(cover.image_mime, "image/png");
    assert_eq!((cover.image_width, cover.image_height), (Some(512), Some(512)));
    assert_eq!(info.path, path.to_string_lossy());
    assert_eq!(info.mtime, mtime(&path));
    assert_eq!(info.album_artist_name, "");
    assert_eq!(info.year, Some(2015));
    assert_eq!(info.mime_type, "audio/mpeg");
    assert_eq!(info.file_size, 72_081);
    assert!((info.length - 10.0).abs() <= 0.1, "length {}", info.length);
}

#[laravel::test]
async fn get_music_brainz_ids_from_vorbis_comments() {
    let info = scan(&song("full-vorbis-comments.flac")).unwrap();

    assert_eq!(info.mbid.as_deref(), Some("11111111-1111-1111-1111-111111111111"));
    assert_eq!(info.album_mbid.as_deref(), Some("22222222-2222-2222-2222-222222222222"));
    assert_eq!(
        info.artist_mbid.as_deref(),
        Some("33333333-3333-3333-3333-333333333333")
    );
    assert_eq!(
        info.album_artist_mbid.as_deref(),
        Some("44444444-4444-4444-4444-444444444444")
    );
}

#[laravel::test]
async fn get_no_music_brainz_ids_from_untagged_file() {
    let info = scan(&song("full.mp3")).unwrap();

    assert_eq!(
        (info.mbid, info.album_mbid, info.artist_mbid, info.album_artist_mbid),
        (None, None, None, None)
    );
}

#[laravel::test]
async fn get_file_info_vorbis_comments_flac() {
    let path = song("full-vorbis-comments.flac");
    let info = scan(&path).unwrap();

    assert_eq!(info.artist_name, "Koel");
    assert_eq!(info.album_name, "Koel Testing Vol. 1");
    assert_eq!(info.album_artist_name, "Koel");
    assert_eq!(info.title, "Amet");
    assert_eq!(info.track, 5);
    assert_eq!(info.disc, 3);
    assert_eq!(info.lyrics, "Foo\r\nbar");
    let cover = info.cover.unwrap();
    assert_eq!(
        cover.data,
        fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/cover.png")).unwrap()
    );
    assert_eq!(cover.image_mime, "image/png");
    assert_eq!((cover.image_width, cover.image_height), (Some(512), Some(512)));
    assert_eq!(info.path, path.to_string_lossy());
    assert_eq!(info.mtime, mtime(&path));
    assert_eq!(info.year, Some(2015));
    assert_eq!(info.mime_type, "audio/flac");
    assert_eq!(info.file_size, 532_201);
    assert!((info.length - 10.0).abs() <= 0.1, "length {}", info.length);
}

#[laravel::test]
async fn song_without_title_has_file_name_as_title() {
    assert_eq!(scan(&song("blank.mp3")).unwrap().title, "blank");
}

#[laravel::test]
async fn an_upload_without_title_takes_its_original_file_name() {
    let info = FileScanner::default()
        .scan(song("blank.mp3"), Some("My Upload.mp3"))
        .unwrap();

    assert_eq!(info.title, "My Upload");
}

fn copy_with_lrc(song_name: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path().join("song.mp3");
    fs::copy(song(song_name), &media).unwrap();
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/simple.lrc"),
        dir.path().join("song.lrc"),
    )
    .unwrap();

    (dir, media)
}

#[laravel::test]
async fn ignore_lrc_file_if_embedded_lyrics_available() {
    let (_dir, media) = copy_with_lrc("full.mp3");

    assert_eq!(scan(&media).unwrap().lyrics, "Foo\rbar");
}

#[laravel::test]
async fn read_lrc_file_if_embedded_lyrics_not_available() {
    let (_dir, media) = copy_with_lrc("blank.mp3");

    assert_eq!(scan(&media).unwrap().lyrics, "Line 1\nLine 2\nLine 3");
}

#[laravel::test]
async fn prefers_synced_lyrics_over_unsynchronised_lyrics() {
    let info = from_info(
        json!({
            "id3v2": {"SYLT": [{"timestampformat": 2, "lyrics": [{"data": "Synced", "timestamp": 0}]}]},
            "tags": {"id3v2": {"unsynchronised_lyric": ["Plain lyrics"]}},
            "playtime_seconds": 100,
        }),
        &song("blank.mp3"),
    );

    assert_eq!(info.lyrics, "[00:00.00]Synced");
}

#[laravel::test]
async fn falls_back_to_unsynchronised_lyrics_when_sylt_uses_frame_timestamps() {
    let info = from_info(
        json!({
            "id3v2": {"SYLT": [{"timestampformat": 1, "lyrics": [{"data": "Synced", "timestamp": 1}]}]},
            "tags": {"id3v2": {"unsynchronised_lyric": ["Plain lyrics"]}},
            "playtime_seconds": 100,
        }),
        &song("blank.mp3"),
    );

    assert_eq!(info.lyrics, "Plain lyrics");
}

#[laravel::test]
async fn html_entities() {
    let info = from_info(
        json!({
            "tags": {"id3v2": {
                "title": ["&#27700;&#35895;&#24195;&#23455;"],
                "album": ["&#23567;&#23721;&#20117;&#12371; Random"],
                "artist": ["&#20304;&#20489;&#32190;&#38899; Unknown"],
            }},
            "encoding": "UTF-8",
            "playtime_seconds": 100,
        }),
        &song("blank.mp3"),
    );

    assert_eq!(info.artist_name, "佐倉綾音 Unknown");
    assert_eq!(info.album_name, "小岩井こ Random");
    assert_eq!(info.title, "水谷広実");
}

// ScanInformationTest

#[laravel::test]
async fn compilation_without_album_artist_belongs_to_various_artists() {
    // ID3 TCMP, then Vorbis COMPILATION and MP4 cpil.
    for flag in ["part_of_a_compilation", "compilation"] {
        let info = from_info(
            json!({"comments": {"title": ["Track"], "artist": ["Track Artist"], "album": ["Compilation"], flag: ["1"]}}),
            &song("full-vorbis-comments.flac"),
        );

        assert_eq!(info.album_artist_name, VARIOUS_ARTISTS, "{flag}");
    }
}

#[laravel::test]
async fn compilation_flag_set_to_false_is_not_a_compilation() {
    let info = from_info(
        json!({"comments": {"title": ["Track"], "artist": ["Track Artist"], "album": ["Album"], "compilation": ["false"]}}),
        &song("full-vorbis-comments.flac"),
    );

    assert_eq!(info.album_artist_name, "");
}

#[laravel::test]
async fn read_the_title_sort_tag() {
    // ID3 TSOT, Vorbis TITLESORT, MP4 sonm.
    for key in ["title_sort_order", "titlesort", "sort_title"] {
        let info = from_info(
            json!({"comments": {"title": ["The Song"], key: ["Song (Sorted)"]}}),
            &song("full-vorbis-comments.flac"),
        );

        assert_eq!(info.title_sort.as_deref(), Some("Song (Sorted)"), "{key}");
    }
}

#[laravel::test]
async fn leave_the_title_sort_empty_without_a_tag() {
    let info = from_info(
        json!({"comments": {"title": ["The Song"]}}),
        &song("full-vorbis-comments.flac"),
    );

    assert_eq!(info.title_sort, None);
}

#[laravel::test]
async fn leave_the_title_sort_empty_with_a_blank_tag() {
    let info = from_info(
        json!({"comments": {"title": ["The Song"], "titlesort": ["   "]}}),
        &song("full-vorbis-comments.flac"),
    );

    assert_eq!(info.title_sort, None);
}

#[laravel::test]
async fn read_the_disc_number_of_an_m4a_file() {
    let info = from_info(
        json!({"comments": {"title": ["Track"], "disc_number": ["2/2"]}}),
        &song("full.mp3"),
    );

    assert_eq!(info.disc, 2);
}

#[laravel::test]
async fn read_the_track_number_and_vinyl_label() {
    let cases = [
        ("5", 5, None),
        ("5/12", 5, None),
        ("B2", 2, Some("B2")),
        ("A1/12", 1, Some("A1")),
        ("AA1", 1, Some("AA1")),
        ("C", 0, Some("C")),
        ("Bonus Track", 0, None),
    ];

    for (tag, track, label) in cases {
        let info = from_info(
            json!({"comments": {"title": ["Track"], "track_number": [tag]}}),
            &song("full.mp3"),
        );

        assert_eq!((info.track, info.track_label.as_deref()), (track, label), "{tag}");
    }
}

#[laravel::test]
async fn read_an_album_artist_tagged_with_a_space() {
    let info = from_info(
        json!({"comments": {"title": ["Track"], "album artist": ["Various Artists"]}}),
        &song("full-vorbis-comments.flac"),
    );

    assert_eq!(info.album_artist_name, "Various Artists");
}

#[laravel::test]
async fn hash_the_file_with_xxh128() {
    let path = song("full-vorbis-comments.flac");
    let info = from_info(json!({"comments": {"title": ["Track"]}}), &path);

    // hash_file('xxh128', ...) in PHP.
    assert_eq!(info.hash, "5a0e5ed5511c472984d2729f3cf7862e");
    assert_eq!(file_hash(song("full.mp3")).unwrap(), "9bedd84654bd18ea98211de9e35378b5");

    let empty = tempfile::NamedTempFile::new().unwrap();
    assert_eq!(file_hash(empty.path()).unwrap(), "99aa06d3014798d86001c324468d497f");
}

// getID3 behavior koel's library depends on, as PHP's FileScanner reads the fixtures.

#[laravel::test]
async fn reproduces_getid3_sylt_parsing() {
    // getID3 drops the byte after each terminator past the first entry, so later lines lose a
    // letter and get the wrong timestamp, in both encodings.
    for name in ["lyrics/sylt-latin1.mp3", "lyrics/sylt-utf8.mp3"] {
        assert_eq!(
            scan(&fixture(name)).unwrap().lyrics,
            "[00:00.08]First line\n[06:24.08]econd line\n[01:02.25]hird line",
            "{name}"
        );
    }
}

#[laravel::test]
async fn accepts_and_rejects_files_as_getid3_does() {
    // Random bytes hold a run of plausible MPEG frames: getID3 takes them for a 37 ms MP2.
    let random = scan(&fixture("broken/random-bytes.mp3")).unwrap();
    assert_eq!(random.length, 0.037_145_833_333_333_336);

    assert_eq!(
        scan(&fixture("broken/wavpack-ffmpeg.wv")),
        Err(UnreadableMediaFile("Empty file".into()))
    );
    assert!(scan(&fixture("broken/empty.mp3")).is_err());
    assert!(scan(&fixture("broken/not-audio.flac")).is_err());
    assert!(scan(&song("fake.mp3")).is_err());
}

#[laravel::test]
async fn measures_vbr_without_a_xing_header_like_getid3() {
    let info = scan(&fixture("mp3/vbr-no-xing.mp3")).unwrap();

    // getID3: audio bytes × 8 ÷ the mean frame bitrate.
    assert_eq!(info.length, 3.016_674_418_604_651_5);
}

#[laravel::test]
async fn measures_lengths_to_the_digit_like_getid3() {
    // getID3's playtime_seconds for each, recorded from PHP's FileScanner (lofty alone rounds to
    // the millisecond).
    let cases = [
        (song("lorem.mp3"), 5.0675),                                        // Xing header (LAME)
        (song("blank.mp3"), 10.083125),                                     // Xing header
        (fixture("mp3/id3v24.mp3"), 1.515_103_082_547_423_2),               // Xing header, LAME tag
        (song("full-vorbis-comments.flac"), 10.083_265_306_122_449),        // samples ÷ rate
        (song("subdir/back-in-black.ogg"), 25.000_687_5),                   // Ogg Vorbis
        (fixture("formats/opus.opus"), 1.7565),                             // Opus, pre-skip included
        (fixture("formats/aac.m4a"), 1.25),                                 // the movie header
    ];

    for (path, length) in cases {
        assert_eq!(scan(&path).unwrap().length, length, "{}", path.display());
    }
}

#[laravel::test]
async fn keeps_getid3_tag_quirks() {
    let wav = scan(&fixture("formats/wav.wav")).unwrap();
    assert_eq!(
        wav.album_name, "Unknown Album",
        "getID3 files RIFF IPRD as product, not album"
    );

    let m4a = scan(&fixture("formats/aac.m4a")).unwrap();
    assert_eq!(m4a.year, None, "getID3 files ©day as creation_date, not year");
    assert_eq!(m4a.title_sort.as_deref(), Some("M4A Sort Title"));

    let entities = scan(&fixture("mp3/html-entities.mp3")).unwrap();
    assert_eq!(entities.title, "Rock & Roll – Live");
    assert_eq!(entities.genre, "R&amp;B", "PHP doesn't decode entities in the genre");

    let gb18030 = scan(&fixture("mp3/non-utf8-gb18030.mp3")).unwrap();
    assert_eq!(
        (gb18030.title.as_str(), gb18030.artist_name.as_str()),
        ("我的歌", "安妮")
    );

    let id3v1 = scan(&fixture("mp3/non-utf8-id3v1.mp3")).unwrap();
    assert_eq!(
        (id3v1.title.as_str(), id3v1.album_name.as_str()),
        ("安妮的歌", "Café Crème")
    );
}

#[laravel::test]
async fn reports_mp4_mime_types_as_getid3_does() {
    // AAC in MP4 is audio/mp4; anything else keeps getID3's quicktime default, as PHP reports an
    // ALAC .m4a.
    assert_eq!(scan(&fixture("formats/aac.m4a")).unwrap().mime_type, "audio/mp4");

    let Some(ffmpeg) = app::helpers::find_ffmpeg_path() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let alac = dir.path().join("alac.m4a");
    let status = std::process::Command::new(ffmpeg)
        .args(["-v", "error", "-f", "lavfi", "-i", "sine=duration=0.5", "-c:a", "alac"])
        .arg(&alac)
        .status()
        .unwrap();
    assert!(status.success());

    assert_eq!(scan(&alac).unwrap().mime_type, "video/quicktime");
}
