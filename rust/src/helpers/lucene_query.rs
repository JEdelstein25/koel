//! Values for Lucene search queries, such as MusicBrainz's.

/// Quotes a value so the search engine matches it as one phrase. Unquoted, a multi-word value is
/// read as separate terms, and a name nobody has heard of still matches something: searching
/// MusicBrainz for `artist:Zzzqqxyw Nonexistent Bandname` returns an artist called "Bandname"
/// with full confidence, where the quoted form correctly returns nothing.
pub fn phrase(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}
