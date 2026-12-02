//! Laravel's `@vite` directive (`Illuminate\Foundation\Vite`), as koel's pages use it: the
//! `<link>` and `<script>` tags for entry points, from the build manifest laravel-vite-plugin
//! writes to `public/build/manifest.json`, or pointing at the dev server while `public/hot` exists.
//!
//! Laravel Rust's `vite()` reads its own public directory and writes other tags (no style
//! preloads, relative URLs), so the pages render PHP's here: preloads first (stylesheets, then
//! modules), then stylesheets, then scripts, with absolute URLs from `asset()`.
//!
//! A test points the pages at another public directory with `app.swap(Vite::in_public(dir))`, as
//! PHP's tests call `withoutVite()`, so they don't need a frontend build.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::helpers::{asset, public_path};

/// The tags for `entries`, as `@vite([...])` renders them without a nonce, integrity hashes or a
/// prefetch strategy (koel sets none). Fails as PHP does when the manifest is missing or doesn't
/// list an entry (`ViteManifestNotFoundException`, `ViteException`).
pub async fn tags(entries: &[&str]) -> laravel::Result<String> {
    match laravel::resolve::<Vite>().await {
        Ok(vite) => tags_in(&vite.public, entries),
        Err(_) => tags_in(&public_path(), entries),
    }
}

/// The public directory the tags come from, when it isn't the repository's (`public_path()`).
pub struct Vite {
    public: PathBuf,
}

impl Vite {
    pub fn in_public(public: impl Into<PathBuf>) -> Self {
        Self { public: public.into() }
    }
}

fn tags_in(public: &Path, entries: &[&str]) -> laravel::Result<String> {
    if let Ok(hot) = std::fs::read_to_string(public.join("hot")) {
        // `devServerUrl`: the file's contents without trailing whitespace.
        let url = hot.trim_end_matches([' ', '\t', '\n', '\r', '\0', '\x0B']);

        return Ok(std::iter::once("@vite/client")
            .chain(entries.iter().copied())
            .map(|entry| tag(&format!("{url}/{entry}")))
            .collect());
    }

    let path = public.join("build/manifest.json");
    let manifest: Value = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(_) => {
            return Err(laravel::Error::msg(format!(
                "Vite manifest not found at: {}",
                path.display()
            )));
        }
    };
    let url = |file: &str| asset(&format!("build/{file}"));

    let mut tags: Vec<String> = Vec::new();
    let mut preloads: Vec<String> = Vec::new();

    for &entry in entries {
        let Some(chunk) = manifest.get(entry) else {
            return Err(laravel::Error::msg(format!(
                "Unable to locate file in Vite manifest: {entry}."
            )));
        };

        preloads.push(url(file(chunk)));

        for import in resolve_imports(&manifest, chunk, &mut Vec::new()) {
            // PHP reads `$manifest[$import]['file']` and fails on an import the manifest lacks.
            let Some(imported) = manifest.get(&import) else {
                return Err(laravel::Error::msg(format!("Undefined array key \"{import}\"")));
            };
            preloads.push(url(file(imported)));

            for css in css(imported) {
                preloads.push(url(css));
                tags.push(tag(&url(css)));
            }
        }

        tags.push(tag(&url(file(chunk))));

        for css in css(chunk) {
            preloads.push(url(css));
            tags.push(tag(&url(css)));
        }
    }

    unique(&mut tags);
    unique(&mut preloads);
    // `sortByDesc(isCssPath)` is stable: stylesheets first, each group in its order.
    preloads.sort_by_key(|url| !is_css_path(url));

    let (stylesheets, scripts): (Vec<String>, Vec<String>) = tags.into_iter().partition(|tag| tag.starts_with("<link"));

    Ok(preloads
        .iter()
        .map(|url| preload_tag(url))
        .chain(stylesheets)
        .chain(scripts)
        .collect())
}

/// `resolveImports`: the chunk's imports, each followed by its own imports, depth first, each once.
fn resolve_imports(manifest: &Value, chunk: &Value, seen: &mut Vec<String>) -> Vec<String> {
    let mut imports = Vec::new();

    for import in strings(chunk, "imports") {
        if seen.iter().any(|seen| seen == import) {
            continue;
        }
        seen.push(import.to_owned());
        imports.push(import.to_owned());

        if let Some(imported) = manifest.get(import) {
            imports.extend(resolve_imports(manifest, imported, seen));
        }
    }

    imports
}

fn file(chunk: &Value) -> &str {
    chunk.get("file").and_then(Value::as_str).unwrap_or_default()
}

fn css(chunk: &Value) -> Vec<&str> {
    strings(chunk, "css")
}

fn strings<'a>(chunk: &'a Value, key: &str) -> Vec<&'a str> {
    chunk
        .get(key)
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

/// `makeTag`.
fn tag(url: &str) -> String {
    if is_css_path(url) {
        format!(r#"<link rel="stylesheet" href="{url}" />"#)
    } else {
        format!(r#"<script type="module" src="{url}"></script>"#)
    }
}

/// `makePreloadTagForChunk`.
fn preload_tag(url: &str) -> String {
    if is_css_path(url) {
        format!(r#"<link rel="preload" as="style" href="{url}" />"#)
    } else {
        format!(r#"<link rel="modulepreload" as="script" href="{url}" />"#)
    }
}

/// `isCssPath`: `/\.(css|less|sass|scss|styl|stylus|pcss|postcss)(\?[^\.]*)?$/`.
fn is_css_path(path: &str) -> bool {
    let path = match path.split_once('?') {
        Some((path, query)) if !query.contains('.') => path,
        _ => path,
    };

    ["css", "less", "sass", "scss", "styl", "stylus", "pcss", "postcss"]
        .iter()
        .any(|extension| path.ends_with(&format!(".{extension}")))
}

fn unique(items: &mut Vec<String>) {
    let mut seen = std::collections::HashSet::new();
    items.retain(|item| seen.insert(item.clone()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_paths_are_recognized_as_php_does() {
        assert!(is_css_path("a/b.css"));
        assert!(is_css_path("a/b.pcss?v=1"));
        assert!(!is_css_path("a/b.css?v=1.2"));
        assert!(!is_css_path("a/b.js"));
        assert!(!is_css_path("a/css"));
    }
}
