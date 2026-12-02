//! Parses query strings without losing repeated keys.

use indexmap::IndexMap;

use super::php;

/// Each key of a query string with all its values, in order, keeping the duplicates that PHP's
/// `parse_str` collapses to the last one. Pairs without `=` are skipped, and so are keys ending
/// in `[]`, the usual array notation, which needs no special handling.
pub fn parse(query_string: &str) -> IndexMap<String, Vec<String>> {
    let mut result: IndexMap<String, Vec<String>> = IndexMap::new();

    if query_string.is_empty() {
        return result;
    }

    for pair in query_string.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        let key = php::urldecode(key);

        if key.ends_with("[]") {
            continue;
        }

        result.entry(key).or_default().push(php::urldecode(value));
    }

    result
}
