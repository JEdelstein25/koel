//! The one integration-test binary. Every `tests/it/<name>.rs` (or `tests/it/<name>/mod.rs`) is
//! a module of it, found by `build.rs`, so a new test file needs no registration. Run one file's
//! tests with `cargo test --test it <name>::`.

#![recursion_limit = "256"]

include!(concat!(env!("OUT_DIR"), "/test_modules.rs"));

/// A `.rs` file directly in `tests/` compiles to a binary of its own, which links the whole app
/// again (about 200 MB and a minute of linking each).
#[test]
fn integration_tests_live_in_tests_it() {
    let tests = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut strays: Vec<String> = std::fs::read_dir(&tests)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|extension| extension == "rs"))
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    strays.sort();

    assert!(
        strays.is_empty(),
        "move {} from rust/tests/ to rust/tests/it/: each file directly in rust/tests/ builds its own test binary",
        strays.join(", "),
    );
}
