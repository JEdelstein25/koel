//! `App\Services\PwaManifestService`: the part `koel:init` uses.

use crate::helpers::public_path;

/// Where koel's old static manifests pointed until someone customized them.
const PLACEHOLDER_HOST: &str = "https://your.koel.host";

/// `removeUncustomizedLegacyFiles`: deletes `public/manifest.json` and `manifest-remote.json`
/// while their `start_url` still begins with the placeholder host, so the generated manifests
/// take over. Customized or unreadable files stay.
pub fn remove_uncustomized_legacy_files() {
    for file in ["manifest.json", "manifest-remote.json"] {
        let path = public_path().join(file);

        if still_points_at_placeholder_host(&path) {
            // `File::delete` gives up quietly.
            let _ = std::fs::remove_file(&path);
        }
    }
}

fn still_points_at_placeholder_host(path: &std::path::Path) -> bool {
    if !path.is_file() {
        return false;
    }

    std::fs::read(path)
        .ok()
        .and_then(|contents| serde_json::from_slice::<serde_json::Value>(&contents).ok())
        .is_some_and(|manifest| {
            manifest
                .get("start_url")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|start_url| start_url.starts_with(PLACEHOLDER_HOST))
        })
}
