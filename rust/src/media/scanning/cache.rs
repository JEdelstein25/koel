//! Port of `App\Services\Scanners\ScannerCacheStrategy` and `ScannerNoCacheStrategy`.

use std::future::Future;

use indexmap::IndexMap;

/// Remembers values by key during a scan, such as the artist and album each name resolves to, so
/// a library of thousands of songs doesn't look the same rows up for every file. When full, the
/// oldest entry goes.
#[derive(Clone, Debug)]
pub struct ScannerCache<V> {
    max_size: usize,
    entries: IndexMap<String, V>,
}

impl<V: Clone> ScannerCache<V> {
    /// A cache of at most `max_size` entries; koel uses 1000.
    pub fn new(max_size: usize) -> Self {
        Self {
            max_size,
            entries: IndexMap::new(),
        }
    }

    /// `ScannerNoCacheStrategy`: every call computes the value.
    pub fn disabled() -> Self {
        Self::new(0)
    }

    /// The value cached under `key`, or the one `callback` computes, which is then cached.
    ///
    /// # Errors
    ///
    /// Returns the callback's error; nothing is cached then.
    pub async fn remember<F, Fut, E>(&mut self, key: &str, callback: F) -> Result<V, E>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<V, E>>,
    {
        if let Some(value) = self.entries.get(key) {
            return Ok(value.clone());
        }
        if self.max_size == 0 {
            return callback().await;
        }
        if self.entries.len() >= self.max_size {
            self.entries.shift_remove_index(0);
        }

        let value = callback().await?;
        self.entries.insert(key.to_owned(), value.clone());

        Ok(value)
    }

    /// Replaces the value cached under `key`, if any, as PHP's cached object changes when the
    /// scanner writes to it.
    pub fn refresh(&mut self, key: &str, value: &V) {
        if let Some(cached) = self.entries.get_mut(key) {
            *cached = value.clone();
        }
    }
}
