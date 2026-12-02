//! `ThemeRepository`.

use laravel::db::col;

use crate::models::Theme;

/// The user's themes, newest first.
pub async fn get_all_by_user(user_id: i64) -> laravel::Result<Vec<Theme>> {
    let mut themes = Theme::query().filter(col("user_id").eq(user_id)).get().await?;
    // PHP sorts the loaded relation, a stable sort that keeps ties in the order they loaded.
    themes.sort_by_key(|theme| std::cmp::Reverse(theme.created));

    Ok(themes)
}

pub async fn find_user_theme_by_id(id: &str, user_id: i64) -> laravel::Result<Option<Theme>> {
    Theme::query()
        .filter(col("user_id").eq(user_id))
        .filter(col("id").eq(id))
        .first()
        .await
}
