//! Port of `App\Services\RichTextSanitizer`, which runs HTMLPurifier. ammonia (html5ever) does the
//! cleaning here; the steps around it make its output read as HTMLPurifier's: XHTML `<br />`, a
//! raw no-break space instead of `&nbsp;`, and no control characters.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use crate::helpers::php;

/// `p,br,strong,b,em,i,u,s,h2,h3,ul,ol,li,a[href]`, with http, https and mailto links.
static CLEANER: LazyLock<ammonia::Builder<'static>> = LazyLock::new(|| {
    let mut builder = ammonia::Builder::empty();
    builder
        .tags(HashSet::from([
            "p", "br", "strong", "b", "em", "i", "u", "s", "h2", "h3", "ul", "ol", "li", "a",
        ]))
        .tag_attributes(HashMap::from([("a", HashSet::from(["href"]))]))
        .url_schemes(HashSet::from(["http", "https", "mailto"]))
        .clean_content_tags(HashSet::from(["script", "style"]))
        .link_rel(None)
        .strip_comments(true);
    builder
});

/// Keeps only the simple formatting the description editor offers. `None` when nothing readable
/// is left.
pub fn sanitize(html: &str) -> Option<String> {
    let input: String = html
        .chars()
        .filter(|character| !character.is_control() || matches!(character, '\t' | '\n' | '\r'))
        .collect();
    let cleaned = CLEANER
        .clean(&input)
        .to_string()
        .replace("<br>", "<br />")
        .replace("&nbsp;", "\u{a0}");
    let sanitized = php::trim(&cleaned);

    if php::trim(&php::strip_tags(sanitized)).is_empty() {
        None
    } else {
        Some(sanitized.to_owned())
    }
}
