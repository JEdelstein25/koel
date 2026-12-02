//! Port of tests/Unit/Services/SimpleLrcReaderTest.php.

use std::fs;

use app::services::simple_lrc_reader::SimpleLrcReader;

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/simple.lrc");

#[laravel::test]
async fn try_read_for_media_file() {
    let dir = tempfile::tempdir().unwrap();
    fs::copy(FIXTURE, dir.path().join("song.lrc")).unwrap();

    assert_eq!(
        SimpleLrcReader.try_read_for_media_file(dir.path().join("song.mp3")),
        "Line 1\nLine 2\nLine 3"
    );
}

#[laravel::test]
async fn falls_back_to_an_uppercase_extension() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("song.LRC"), "\u{a0}[00:01.00]Hi\0\n").unwrap();

    // Only PHP's trim set is stripped: the leading no-break space stays.
    assert_eq!(
        SimpleLrcReader.try_read_for_media_file(dir.path().join("song.flac")),
        "\u{a0}[00:01.00]Hi"
    );
}

#[laravel::test]
async fn only_the_last_extension_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let album = dir.path().join("v1.0 album");
    fs::create_dir(&album).unwrap();
    fs::write(album.join("01. song.lrc"), "lyrics").unwrap();

    assert_eq!(
        SimpleLrcReader.try_read_for_media_file(album.join("01. song.mp3")),
        "lyrics"
    );
}

#[laravel::test]
async fn returns_empty_without_an_lrc_file() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("other.lrc"), "lyrics").unwrap();
    fs::create_dir(dir.path().join("dir.lrc")).unwrap();

    assert_eq!(SimpleLrcReader.try_read_for_media_file(dir.path().join("song.mp3")), "");
    assert_eq!(SimpleLrcReader.try_read_for_media_file(dir.path().join("dir.mp3")), "");
}
