//! `(new HTMLPurifier())->purify()` with HTMLPurifier's default configuration, which
//! `ThemeStoreRequest` runs on a theme's colors and font family.
//!
//! ammonia (html5ever) does the cleaning, allowing the elements and attributes of HTMLPurifier's
//! default XHTML 1.0 Transitional set (without `style`, `class` and `id`, which it filters or turns
//! off); the steps around it make the output read as HTMLPurifier's: escaped `&`, `<` and `>`, a raw
//! no-break space instead of `&nbsp;`, XHTML `<br />`, no control characters, and the text otherwise
//! as it came, whitespace included. Plain text, such as a color or a font list, comes out as PHP's.
//! Markup can differ in details HTMLPurifier adds, such as the `alt` it gives an `<img>`.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

static PURIFIER: LazyLock<ammonia::Builder<'static>> = LazyLock::new(|| {
    let mut builder = ammonia::Builder::empty();
    builder
        .tags(HashSet::from([
            "a",
            "abbr",
            "acronym",
            "b",
            "bdo",
            "big",
            "blockquote",
            "br",
            "caption",
            "center",
            "cite",
            "code",
            "col",
            "colgroup",
            "dd",
            "del",
            "dfn",
            "dir",
            "div",
            "dl",
            "dt",
            "em",
            "font",
            "h1",
            "h2",
            "h3",
            "h4",
            "h5",
            "h6",
            "hr",
            "i",
            "img",
            "ins",
            "kbd",
            "li",
            "menu",
            "ol",
            "p",
            "pre",
            "q",
            "s",
            "samp",
            "small",
            "span",
            "strike",
            "strong",
            "sub",
            "sup",
            "table",
            "tbody",
            "td",
            "tfoot",
            "th",
            "thead",
            "tr",
            "tt",
            "u",
            "ul",
            "var",
        ]))
        .generic_attributes(HashSet::from(["title", "dir", "lang"]))
        .tag_attributes(HashMap::from([
            ("a", HashSet::from(["href"])),
            ("img", HashSet::from(["src", "alt", "width", "height"])),
        ]))
        .url_schemes(HashSet::from(["http", "https", "mailto", "ftp", "nntp", "news", "tel"]))
        .clean_content_tags(HashSet::from(["script", "style"]))
        .link_rel(None)
        .strip_comments(true);
    builder
});

pub fn purify(html: &str) -> String {
    let input: String = html
        .chars()
        .filter(|character| !character.is_control() || matches!(character, '\t' | '\n' | '\r'))
        .collect();

    PURIFIER
        .clean(&input)
        .to_string()
        .replace("<br>", "<br />")
        .replace("&nbsp;", "\u{a0}")
}
