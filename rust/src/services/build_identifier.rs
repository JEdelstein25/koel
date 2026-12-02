//! `App\Services\BuildIdentifier` and the `koel_build_id()` helper: the ID Vite writes to the
//! frontend's `public/build/build-id`, which `X-Koel-Build` carries so open tabs notice a new
//! release.

use std::path::Path;

/// `koel_build_id()`: the build ID in the repository's `public` directory.
pub async fn koel_build_id() -> Option<String> {
    get_id(&crate::helpers::public_path()).await
}

/// `getId`: the trimmed `build/build-id` under `public`. None when the file is missing or empty,
/// or while Vite's dev server runs (`public/hot` exists, Vite's `isRunningHot`).
pub async fn get_id(public: &Path) -> Option<String> {
    if tokio::fs::try_exists(public.join("hot")).await.unwrap_or(false) {
        return None;
    }

    let id = tokio::fs::read_to_string(public.join("build/build-id")).await.ok()?;
    let id = id.trim();

    (!id.is_empty()).then(|| id.to_owned())
}
