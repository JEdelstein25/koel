//! jaybizzle/crawler-detect 1.3.11's `CrawlerDetect::isCrawler()`, which the demo's new session
//! asks to give crawlers the fixed demo account.
//!
//! `crawlers.txt` and `exclusions.txt` are its `Crawlers` and `Exclusions` patterns, one per line,
//! as PHP evaluates them. Regenerate them from the root `vendor/` after upgrading the package:
//!
//! ```sh
//! cd vendor/jaybizzle/crawler-detect
//! for f in Crawlers Exclusions; do php -r 'require "src/Fixtures/AbstractProvider.php"; require "src/Fixtures/'$f'.php"; $c="Jaybizzle\\CrawlerDetect\\Fixtures\\'$f'"; foreach ((new $c)->getAll() as $p) echo $p, "\n";' > ../../../rust/src/services/crawler_detect/$(echo $f | tr A-Z a-z).txt; done
//! ```

use std::sync::LazyLock;

use laravel::http::Request;
use regex::bytes::{Regex, RegexBuilder};

/// `Headers`: the headers that carry the user agent, in the order PHP joins them.
const UA_HEADERS: [&str; 11] = [
    "user-agent",
    "x-operamini-phone-ua",
    "x-device-user-agent",
    "x-original-user-agent",
    "x-skyfire-phone",
    "x-bolt-phone-ua",
    "device-stock-ua",
    "x-ucbrowser-device-ua",
    "from",
    "x-scanner",
    "sec-ch-ua",
];

/// The patterns compiled as PHP's `/(a|b|...)/i` without `u`: bytes, ASCII-only case folding.
fn compile(patterns: &str) -> Regex {
    let alternatives: Vec<&str> = patterns
        .lines()
        // The one lookahead, which the regex crate lacks. Only whether something matches counts, so
        // "not followed by Search" is spelled out.
        .map(|pattern| match pattern {
            "Yandex(?!Search)" => "Yandex(?:$|[^s]|s(?:$|[^e]|e(?:$|[^a]|a(?:$|[^r]|r(?:$|[^c]|c(?:$|[^h]))))))",
            pattern => pattern,
        })
        .collect();

    RegexBuilder::new(&format!("({})", alternatives.join("|")))
        .case_insensitive(true)
        .unicode(false)
        .size_limit(64 * 1024 * 1024)
        .build()
        .expect("crawler-detect's patterns compile")
}

static CRAWLERS: LazyLock<Regex> = LazyLock::new(|| compile(include_str!("crawlers.txt")));
static EXCLUSIONS: LazyLock<Regex> = LazyLock::new(|| compile(include_str!("exclusions.txt")));

/// `isCrawler()` for the request, with the user agent `CrawlerDetect` builds from `$_SERVER`: each
/// user-agent header's value followed by a space.
#[must_use]
pub fn is_request_crawler(request: &Request) -> bool {
    let mut agent = Vec::new();
    for name in UA_HEADERS {
        // PHP's server joins repeated headers into one `$_SERVER` entry with ", ".
        let values: Vec<&[u8]> = request.headers().get_all(name).iter().map(|v| v.as_bytes()).collect();
        if !values.is_empty() {
            agent.extend_from_slice(&values.join(&b", "[..]));
            agent.push(b' ');
        }
    }

    is_crawler(&agent)
}

/// `isCrawler($userAgent)`: whether the user agent, without the exclusions, matches a crawler.
#[must_use]
pub fn is_crawler(user_agent: &[u8]) -> bool {
    let agent = EXCLUSIONS.replace_all(user_agent, &b""[..]);
    // PHP's `trim()`: spaces, tabs, newlines, carriage returns, NUL and vertical tabs.
    let trimmed = trim(&agent);
    if trimmed.is_empty() {
        return false;
    }

    CRAWLERS.is_match(trimmed)
}

fn trim(bytes: &[u8]) -> &[u8] {
    let strip = |byte: &u8| matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | b'\0' | b'\x0B');
    let start = bytes.iter().position(|b| !strip(b)).unwrap_or(bytes.len());
    let end = bytes.iter().rposition(|b| !strip(b)).map_or(start, |end| end + 1);
    &bytes[start..end]
}
