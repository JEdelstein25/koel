use laravel::model::model;

/// A row of the `encyclopedia` cache store, which keeps artist and album information from
/// Last.fm, Wikipedia and the like. `value` is what PHP's cache serialized.
#[model(table = "encyclopedia_cache")]
pub struct EncyclopediaCache {
    #[key]
    pub key: String,
    pub value: String,
    /// When it expires, in seconds since the Unix epoch.
    pub expiration: i64,
}
