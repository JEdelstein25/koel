use std::fmt::Write as _;
use std::path::Path;

fn main() {
    println!("cargo::rerun-if-changed=database/migrations");
    println!("cargo::rerun-if-changed=tests/it");
    write_test_modules();
}

/// Lists the modules of the one integration-test binary, `tests/it/main.rs`: every
/// `tests/it/<name>.rs` and `tests/it/<name>/mod.rs`, so a new test file runs without being
/// registered anywhere.
fn write_test_modules() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/it");
    let mut modules: Vec<(String, std::path::PathBuf)> = std::fs::read_dir(&root)
        .expect("tests/it is readable")
        .filter_map(|entry| {
            let path = entry.expect("tests/it is readable").path();
            let name = path.file_stem()?.to_str()?.to_owned();

            if path.is_dir() {
                let module = path.join("mod.rs");
                module.is_file().then_some((name, module))
            } else {
                (path.extension()? == "rs" && name != "main").then_some((name, path))
            }
        })
        .collect();
    modules.sort();

    let mut source = String::new();
    for (name, path) in modules {
        writeln!(source, "#[path = {:?}]\nmod {name};", path.display().to_string()).unwrap();
    }

    let out = Path::new(&std::env::var("OUT_DIR").expect("cargo sets OUT_DIR")).join("test_modules.rs");
    std::fs::write(out, source).expect("OUT_DIR is writable");
}
