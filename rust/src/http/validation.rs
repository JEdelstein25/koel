//! Validation messages in koel's wording.
//!
//! Laravel Rust words its built-in rules' messages the Laravel 11 way, such as "The email field
//! must be a valid email address.", while koel's `resources/lang/en/validation.php` keeps older
//! wording: "The email must be a valid email address.". Laravel Rust has no app-wide override, and
//! its `InvalidInput` holds only rendered messages, so every 422 body is rewritten here from the
//! messages: each one that a built-in rule's template rendered becomes koel's message with the
//! same values. A message that matches no template, such as a feature's own message, a custom
//! rule's, or one rendered with a `label`, stays as it is.
//!
//! The templates are Laravel Rust 0.1.4's defaults. tests/it/validation_messages.rs fails when an
//! upgrade changes one, because the message then stays in Laravel Rust's wording.

use std::sync::LazyLock;

use indexmap::IndexMap;
use laravel::str::Str;
use laravel::validation::InvalidInput;
use regex::{Captures, Regex};
use serde::Serialize;

/// Laravel Rust's template, and koel's message for the same failure, for each built-in rule
/// whose wording differs. The first template that matches wins. Entries whose two sides are the
/// same keep a message that a later, shorter template would also match, such as `after_or_equal`'s
/// "after or equal to :date", which `after`'s "after :date" matches.
const WORDING: &[(&str, &str)] = &[
    // Kept as they are...
    (
        "The :attribute field must be a date after or equal to :date.",
        "The :attribute field must be a date after or equal to :date.",
    ),
    (
        "The :attribute field must be a date before or equal to :date.",
        "The :attribute field must be a date before or equal to :date.",
    ),
    (
        "The :attribute field is required when none of :values are present.",
        "The :attribute field is required when none of :values are present.",
    ),
    // Rewritten to koel's wording. `after_today` and `before_today` render as `after` and
    // `before` with "today" as the date, as PHP's `after:today` does...
    (
        "The :attribute field must be accepted.",
        "The :attribute must be accepted.",
    ),
    (
        "The :attribute field must be a date after :date.",
        "The :attribute must be a date after :date.",
    ),
    (
        "The :attribute field must only contain letters.",
        "The :attribute may only contain letters.",
    ),
    (
        "The :attribute field must only contain letters, numbers, dashes, and underscores.",
        "The :attribute may only contain letters, numbers, and dashes.",
    ),
    (
        "The :attribute field must only contain letters and numbers.",
        "The :attribute may only contain letters and numbers.",
    ),
    (
        "The :attribute field must be an array.",
        "The :attribute must be an array.",
    ),
    (
        "The :attribute field must be a date before :date.",
        "The :attribute must be a date before :date.",
    ),
    (
        "The :attribute field must be between :min and :max.",
        "The :attribute must be between :min and :max.",
    ),
    (
        "The :attribute field confirmation does not match.",
        "The :attribute confirmation does not match.",
    ),
    (
        "The :attribute field must be a valid date.",
        "The :attribute is not a valid date.",
    ),
    (
        "The :attribute field must match the format :format.",
        "The :attribute does not match the format :format.",
    ),
    (
        "The :attribute field and :other must be different.",
        "The :attribute and :other must be different.",
    ),
    (
        "The :attribute field must be :digits digits.",
        "The :attribute must be :digits digits.",
    ),
    (
        "The :attribute field must be between :min and :max digits.",
        "The :attribute must be between :min and :max digits.",
    ),
    (
        "The :attribute field must be a valid email address.",
        "The :attribute must be a valid email address.",
    ),
    (
        "The :attribute field must have a value.",
        "The :attribute field is required.",
    ),
    (
        "The :attribute field must be an image.",
        "The :attribute must be an image.",
    ),
    (
        "The :attribute field must be an integer.",
        "The :attribute must be an integer.",
    ),
    (
        "The :attribute field must be a valid IP address.",
        "The :attribute must be a valid IP address.",
    ),
    (
        "The :attribute field must be a valid JSON string.",
        "The :attribute must be a valid JSON string.",
    ),
    (
        "The :attribute field must not be greater than :max.",
        "The :attribute may not be greater than :max.",
    ),
    (
        "The :attribute field must not be greater than :max kilobytes.",
        "The :attribute may not be greater than :max kilobytes.",
    ),
    (
        "The :attribute field must not be greater than :max characters.",
        "The :attribute may not be greater than :max characters.",
    ),
    (
        "The :attribute field must not have more than :max items.",
        "The :attribute may not have more than :max items.",
    ),
    (
        "The :attribute field must be a file of type: :values.",
        "The :attribute must be a file of type: :values.",
    ),
    (
        "The :attribute field must be at least :min.",
        "The :attribute must be at least :min.",
    ),
    (
        "The :attribute field must be at least :min kilobytes.",
        "The :attribute must be at least :min kilobytes.",
    ),
    (
        "The :attribute field must be at least :min characters.",
        "The :attribute must be at least :min characters.",
    ),
    (
        "The :attribute field must have at least :min items.",
        "The :attribute must have at least :min items.",
    ),
    (
        "The :attribute field must be a number.",
        "The :attribute must be a number.",
    ),
    // `not_regex` shares this template, but koel's file has no `not_regex` line, so PHP words it as
    // Laravel does. koel doesn't use `not_regex`...
    (
        "The :attribute field format is invalid.",
        "The :attribute format is invalid.",
    ),
    (
        "The :attribute field is required when :values are present.",
        "The :attribute field is required when :values is present.",
    ),
    (
        "The :attribute field must match :other.",
        "The :attribute and :other must match.",
    ),
    (
        "The :attribute field must be a string.",
        "The :attribute must be a string.",
    ),
    (
        "The :attribute field must be a valid timezone.",
        "The :attribute must be a valid zone.",
    ),
    (
        "The :attribute field must be a valid URL.",
        "The :attribute format is invalid.",
    ),
];

/// A template's pattern, which captures each placeholder, and koel's message.
struct Wording {
    pattern: Regex,
    koel: &'static str,
}

static PLACEHOLDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r":([A-Za-z_]+)").expect("the placeholder pattern compiles"));

static WORDINGS: LazyLock<Vec<Wording>> = LazyLock::new(|| {
    WORDING
        .iter()
        .map(|(template, koel)| {
            let mut pattern = String::from("^");
            let mut rest = 0;
            for found in PLACEHOLDER.captures_iter(template) {
                let whole = found.get(0).expect("a match has a whole");
                pattern.push_str(&regex::escape(&template[rest..whole.start()]));
                let name = &found[1];
                // Numbers have no spaces, which tells "at least :min." from "at least :min items."...
                let value = if matches!(name, "min" | "max" | "digits") {
                    r"\S+?"
                } else {
                    ".+?"
                };
                pattern.push_str(&format!("(?P<{name}>{value})"));
                rest = whole.end();
            }
            pattern.push_str(&regex::escape(&template[rest..]));
            pattern.push('$');
            Wording {
                pattern: Regex::new(&pattern).expect("a template's pattern compiles"),
                koel,
            }
        })
        .collect()
});

/// The JSON body PHP returns for these errors: koel's messages, and the first of them with the
/// number of others as the summary.
pub fn koel_body(errors: &InvalidInput) -> String {
    let errors: IndexMap<&str, Vec<String>> = errors
        .errors()
        .iter()
        .map(|(field, messages)| {
            let messages = messages.iter().map(|message| koel_message(field, message)).collect();
            (field.as_str(), messages)
        })
        .collect();

    let mut messages = errors.values().flatten();
    let message = match (messages.next(), messages.count()) {
        (None, _) => "The given data was invalid.".to_owned(),
        (Some(first), 0) => first.clone(),
        (Some(first), 1) => format!("{first} (and 1 more error)"),
        (Some(first), more) => format!("{first} (and {more} more errors)"),
    };

    #[derive(Serialize)]
    struct Body<'a> {
        message: String,
        errors: IndexMap<&'a str, Vec<String>>,
    }

    let json = serde_json::to_string(&Body { message, errors }).expect("the errors serialize");
    super::errors::php_escape(&json, true)
}

/// koel's message for a message Laravel Rust rendered for `field`, or the message as it is.
fn koel_message(field: &str, message: &str) -> String {
    let attribute = attribute(field);
    WORDINGS
        .iter()
        .find_map(|wording| {
            let found = wording.pattern.captures(message)?;
            (found["attribute"] == attribute).then(|| render(wording.koel, &found))
        })
        .unwrap_or_else(|| message.to_owned())
}

fn render(koel: &str, found: &Captures<'_>) -> String {
    PLACEHOLDER
        .replace_all(koel, |name: &Captures<'_>| match &name[1] {
            "format" => php_date_formats(&found["format"]),
            name => found.name(name).map_or("", |value| value.as_str()).to_owned(),
        })
        .into_owned()
}

/// The field's name as Laravel Rust and PHP put it in messages: the path of a list item, such as
/// `song_ids.0`, as it is; any other name in words, such as "first name" for `firstName`.
fn attribute(field: &str) -> String {
    if field.split('.').any(|segment| segment.parse::<usize>().is_ok()) {
        field.to_owned()
    } else {
        field.snake().replace("_", " ")
    }
}

/// PHP's `date_format` names its formats in PHP's `date()` letters, such as `Y-m-d`, where Laravel
/// Rust names them in strftime, such as `%Y-%m-%d`.
fn php_date_formats(formats: &str) -> String {
    let mut php = String::with_capacity(formats.len());
    let mut chars = formats.chars();
    while let Some(character) = chars.next() {
        if character != '%' {
            php.push(character);
            continue;
        }
        match chars.next() {
            Some('Y') => php.push('Y'),
            Some('y') => php.push('y'),
            Some('m') => php.push('m'),
            Some('d') => php.push('d'),
            Some('e') => php.push('j'),
            Some('B') => php.push('F'),
            Some('b') => php.push('M'),
            Some('A') => php.push('l'),
            Some('a') => php.push('D'),
            Some('H') => php.push('H'),
            Some('I') => php.push('h'),
            Some('M') => php.push('i'),
            Some('S') => php.push('s'),
            Some('p') => php.push('A'),
            Some('z') => php.push('O'),
            Some('Z') => php.push('T'),
            Some('%') => php.push('%'),
            Some(other) => {
                php.push('%');
                php.push(other);
            }
            None => php.push('%'),
        }
    }
    php
}
