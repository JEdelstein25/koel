//! `App\Services\PublicStorageLinker`: links `public/storage` to `storage/app/public`, as
//! `php artisan storage:link --relative --force` does, unless the link already resolves there.

use std::path::{Component, Path, PathBuf};

use crate::helpers::{public_path, storage_path};

/// Returns whether `public/storage` resolves to `storage/app/public` afterwards. A link that
/// resolves there, relative or absolute, is left alone; one that resolves elsewhere or nowhere is
/// replaced by a relative one. Like `storage:link`, a file or directory that isn't a link is left in
/// place and still counts as linked.
pub fn link() -> bool {
    let link = public_path().join("storage");
    let target = storage_path().join("app/public");

    if link_is_up_to_date(&link, &target) {
        return true;
    }

    match create_relative_link(&link, &target) {
        Ok(()) => true,
        Err(error) => {
            // PHP's `rescue()` reports the exception.
            laravel::report(error);

            false
        }
    }
}

fn link_is_up_to_date(link: &Path, target: &Path) -> bool {
    let Ok(target) = std::fs::canonicalize(target) else {
        return false;
    };

    link.is_symlink() && std::fs::canonicalize(link).is_ok_and(|resolved| resolved == target)
}

/// `StorageLinkCommand` with `--relative --force`, for one link.
fn create_relative_link(link: &Path, target: &Path) -> std::io::Result<()> {
    if link.exists() && !link.is_symlink() {
        // "The [public/storage] link already exists.", and the command still succeeds.
        return Ok(());
    }

    if link.is_symlink() {
        std::fs::remove_file(link)?;
    }

    let directory = link.parent().unwrap_or(link);
    std::os::unix::fs::symlink(relative_path(&absolute(target)?, &absolute(directory)?), link)
}

/// The path as given, made absolute and with `.` and `..` resolved by name, as Symfony's
/// `makePathRelative` reads it (without resolving links).
fn absolute(path: &Path) -> std::io::Result<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in std::path::absolute(path)?.components() {
        match component {
            Component::ParentDir => {
                normalized.pop();
            }
            Component::CurDir => {}
            other => normalized.push(other),
        }
    }

    Ok(normalized)
}

/// Symfony's `Filesystem::makePathRelative($target, $directory)`, without its trailing slash.
fn relative_path(target: &Path, directory: &Path) -> PathBuf {
    let target: Vec<_> = target.components().collect();
    let directory: Vec<_> = directory.components().collect();
    let common = target.iter().zip(&directory).take_while(|(a, b)| a == b).count();

    let mut relative: PathBuf = std::iter::repeat_n(Component::ParentDir, directory.len() - common).collect();
    relative.extend(&target[common..]);

    relative
}
