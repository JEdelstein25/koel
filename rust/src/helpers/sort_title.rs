//! The value songs sort by when sorted by title: "The Song" becomes "Song, The".

use std::sync::LazyLock;

use regex::Regex;

use super::title_case_table::TITLE_CASE;

pub const MAX_LENGTH: usize = 191;

pub const ARTICLES: [&str; 9] = ["The", "A", "An", "El", "La", "Los", "Las", "Le", "Les"];

static LEADING_ARTICLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?i)^({})\s+(.+)$", ARTICLES.join("|"))).expect("the article pattern is valid")
});

static INVISIBLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\p{Cf}").expect("the format character pattern is valid"));

/// Laravel's `Str::INVISIBLE_CHARACTERS` that aren't format characters, which
/// [`remove_invisible_characters`] has already removed.
const INVISIBLE_NON_FORMAT: [char; 9] = [
    '\u{034F}',
    '\u{115F}',
    '\u{1160}',
    '\u{17B4}',
    '\u{17B5}',
    '\u{2800}',
    '\u{3164}',
    '\u{FFA0}',
    '\u{1D159}',
];

pub fn from_title(title: &str) -> String {
    let title = remove_invisible_characters(title);

    let sort_title = match LEADING_ARTICLE.captures(&title) {
        Some(captures) => format!("{}, {}", upper_first(&captures[2]), &captures[1]),
        None => title,
    };

    clean(&sort_title)
}

/// Removes invisible characters and cuts the value to [`MAX_LENGTH`] characters.
pub fn clean(sort_title: &str) -> String {
    remove_invisible_characters(sort_title)
        .chars()
        .take(MAX_LENGTH)
        .collect()
}

/// Removes format characters (`\p{Cf}`), then trims what Laravel's `Str::trim` trims.
fn remove_invisible_characters(text: &str) -> String {
    INVISIBLE
        .replace_all(text, "")
        .trim_matches(|c: char| c.is_whitespace() || c == '\0' || INVISIBLE_NON_FORMAT.contains(&c))
        .to_owned()
}

/// Laravel's `Str::ucfirst`, which is PHP's `mb_ucfirst`: the first character in title case.
fn upper_first(value: &str) -> String {
    let mut characters = value.chars();
    let Some(first) = characters.next() else {
        return String::new();
    };

    let mut result = match TITLE_CASE.binary_search_by_key(&first, |(character, _)| *character) {
        Ok(index) => TITLE_CASE[index].1.to_owned(),
        Err(_) => first.to_uppercase().collect(),
    };
    result.extend(characters);

    result
}
