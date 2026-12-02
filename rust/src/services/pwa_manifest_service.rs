//! `App\Services\PwaManifestService`: the web app manifests of the app and the remote controller,
//! and the cleanup of the static manifests older koel versions shipped in `public/` (`koel:init`).

use std::path::Path;

use serde_json::{Value, json};

use crate::helpers::{base_url, public_path, static_url};
use crate::services::setting_service::koel_branding;

const PLACEHOLDER_HOST: &str = "https://your.koel.host";

/// `getAppManifest`.
pub async fn get_app_manifest() -> laravel::Result<Value> {
    Ok(build_manifest(&koel_branding().await?.name, &base_url()))
}

/// `getRemoteManifest`.
pub async fn get_remote_manifest() -> laravel::Result<Value> {
    let name = format!("{} Remote Controller", koel_branding().await?.name);

    Ok(build_manifest(&name, &format!("{}remote", base_url())))
}

/// `removeUncustomizedLegacyFiles`: deletes `public/manifest.json` and `manifest-remote.json`
/// when their `start_url` still points at the placeholder host they shipped with. Files that can't
/// be read or parsed, or were customized, stay.
pub fn remove_uncustomized_legacy_files() {
    remove_uncustomized_legacy_files_in(&public_path());
}

fn remove_uncustomized_legacy_files_in(public: &Path) {
    for file in ["manifest.json", "manifest-remote.json"] {
        let path = public.join(file);

        if still_points_at_placeholder_host(&path) {
            // `File::delete` gives up quietly.
            let _ = std::fs::remove_file(&path);
        }
    }
}

fn build_manifest(name: &str, start_url: &str) -> Value {
    json!({
        "name": name,
        "start_url": start_url,
        "display": "standalone",
        "orientation": "portrait",
        "icons": [
            {
                "src": static_url(Some("img/icon.png")),
                "sizes": "192x192",
                "type": "image/png",
            },
        ],
        "background_color": "#111111",
        "description": "Personal audio streaming service that works.",
        "theme_color": "#111111",
    })
}

fn still_points_at_placeholder_host(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }

    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|manifest| manifest.get("start_url")?.as_str().map(str::to_owned))
        .is_some_and(|start_url| start_url.starts_with(PLACEHOLDER_HOST))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn public() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn removes_legacy_manifests_still_pointing_at_the_placeholder_host() {
        let dir = public();
        std::fs::write(
            dir.path().join("manifest.json"),
            r#"{"start_url":"https://your.koel.host"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("manifest-remote.json"),
            r#"{"start_url":"https:\/\/your.koel.host\/remote"}"#,
        )
        .unwrap();

        remove_uncustomized_legacy_files_in(dir.path());

        assert!(!dir.path().join("manifest.json").exists());
        assert!(!dir.path().join("manifest-remote.json").exists());
    }

    #[test]
    fn keeps_malformed_and_customized_legacy_manifests() {
        let dir = public();
        std::fs::write(dir.path().join("manifest.json"), "not json at all").unwrap();
        let customized = r#"{"start_url":"https://music.example.com","name":"My Tunes"}"#;
        std::fs::write(dir.path().join("manifest-remote.json"), customized).unwrap();

        remove_uncustomized_legacy_files_in(dir.path());

        assert_eq!(
            std::fs::read_to_string(dir.path().join("manifest.json")).unwrap(),
            "not json at all"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("manifest-remote.json")).unwrap(),
            customized
        );
    }

    #[cfg(unix)]
    #[test]
    fn keeps_unreadable_legacy_manifest() {
        use std::os::unix::fs::PermissionsExt;

        let dir = public();
        let path = dir.path().join("manifest.json");
        std::fs::write(&path, r#"{"start_url":"https://your.koel.host"}"#).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads any file; the case only means something for other users.
        let readable = std::fs::read(&path).is_ok();

        remove_uncustomized_legacy_files_in(dir.path());

        assert_eq!(path.exists(), !readable);
    }
}
