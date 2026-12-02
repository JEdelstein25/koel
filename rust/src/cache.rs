//! koel's `encyclopedia` cache store (config/cache.php): artist and album information from
//! Last.fm, MusicBrainz, Wikipedia and the like, kept in the `encyclopedia_cache` table so that
//! clearing the default cache doesn't refetch it all.
//!
//! The table is PHP's, with `expiration` in Unix seconds, which Laravel Rust's `database` driver
//! (timestamps) can't use, so the store has a driver of its own. PHP and Rust share the entries:
//! the store keeps them as Illuminate's `DatabaseStore` does, under PHP's cache prefix
//! ([`KEY_PREFIX`], `'laravel' . cache_key(...)`) and as PHP `serialize()`d values, so each
//! backend reads what the other looked up. The Repository hands the store JSON; the store writes
//! it as PHP's `serialize()` of the same array and reads PHP's values back as JSON (see
//! [`to_php`] and [`from_php`]). PHP's `forever` is 315360000 seconds.
//!
//! Read it with `laravel::cache::store(app::cache::ENCYCLOPEDIA)`.

use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use laravel::cache::Store;
use laravel::db::{self, Driver, col, values};
use serde_json::{Map, Number, Value};

/// The store's name.
pub const ENCYCLOPEDIA: &str = "encyclopedia";

/// PHP's cache prefix (`prefix` in config/cache.php), in front of every key.
pub const KEY_PREFIX: &str = "laravel";

const TABLE: &str = "encyclopedia_cache";

pub struct EncyclopediaStore;

fn now() -> i64 {
    laravel::now().timestamp().as_second()
}

fn expiration(ttl: Duration) -> i64 {
    now().saturating_add(i64::try_from(ttl.as_secs()).unwrap_or(i64::MAX))
}

/// PHP's key for the Repository's: Rust's cache prefix swapped for PHP's.
fn key(key: &str) -> String {
    let config = laravel::config();
    let rust_prefix = config.section::<laravel::config::cache::Cache>().prefix.as_str();
    format!("{KEY_PREFIX}{}", key.strip_prefix(rust_prefix).unwrap_or(key))
}

fn values() -> db::Builder {
    db::table(TABLE)
}

/// Whether Illuminate's `DatabaseStore` base64-encodes values with a NUL byte on this connection.
fn base64_nul() -> laravel::Result<bool> {
    Ok(matches!(
        db::default_connection()?.driver(),
        Driver::Postgres | Driver::Sqlite
    ))
}

/// `DatabaseStore::serialize()` of the JSON the Repository hands the store.
fn serialize(json: &str) -> laravel::Result<String> {
    let value: Value = serde_json::from_str(json)?;
    let serialized = to_php(&value);

    Ok(if serialized.contains('\0') && base64_nul()? {
        BASE64.encode(serialized)
    } else {
        serialized
    })
}

/// `DatabaseStore::unserialize()`, as JSON for the Repository; `None` for what isn't a PHP value
/// of null, a scalar or an array of them, such as an object, which is then a miss.
fn unserialize(stored: &str) -> laravel::Result<Option<String>> {
    let bytes = if !stored.contains([':', ';']) && base64_nul()? {
        match BASE64.decode(stored) {
            Ok(bytes) => bytes,
            Err(_) => return Ok(None),
        }
    } else {
        stored.as_bytes().to_vec()
    };

    Ok(from_php(&bytes).map(|value| value.to_string()))
}

/// PHP's `serialize()` of the array or scalar `value` stands for: lists get keys 0..n-1, and
/// object keys that are canonical decimal integers become integer keys, as PHP's arrays make them.
pub fn to_php(value: &Value) -> String {
    let mut out = String::new();
    write_php(value, &mut out);
    out
}

fn write_php(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("N;"),
        Value::Bool(bool) => out.push_str(if *bool { "b:1;" } else { "b:0;" }),
        Value::Number(number) => match number.as_i64() {
            Some(int) => out.push_str(&format!("i:{int};")),
            // Rust's shortest round-trip form, which PHP's unserialize() reads back exactly.
            None => out.push_str(&format!("d:{};", number.as_f64().unwrap_or_default())),
        },
        Value::String(string) => write_string(string, out),
        Value::Array(items) => {
            out.push_str(&format!("a:{}:{{", items.len()));
            for (index, item) in items.iter().enumerate() {
                out.push_str(&format!("i:{index};"));
                write_php(item, out);
            }
            out.push('}');
        }
        Value::Object(entries) => {
            out.push_str(&format!("a:{}:{{", entries.len()));
            for (key, item) in entries {
                match key.parse::<i64>() {
                    Ok(int) if int.to_string() == *key => out.push_str(&format!("i:{int};")),
                    _ => write_string(key, out),
                }
                write_php(item, out);
            }
            out.push('}');
        }
    }
}

fn write_string(string: &str, out: &mut String) {
    out.push_str(&format!("s:{}:\"{string}\";", string.len()));
}

/// The JSON of a PHP `serialize()`d null, scalar or array: an array with keys 0..n-1 in order is
/// a list, any other an object. `None` for anything else (objects, references, enums, INF and NAN),
/// for strings that aren't UTF-8, and for malformed input.
pub fn from_php(bytes: &[u8]) -> Option<Value> {
    let mut reader = Reader { bytes, at: 0 };
    let value = reader.value()?;
    (reader.at == bytes.len()).then_some(value)
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

enum Key {
    Int(i64),
    String(String),
}

impl Reader<'_> {
    fn value(&mut self) -> Option<Value> {
        let tag = *self.bytes.get(self.at)?;
        self.at += 1;
        if tag == b'N' {
            self.expect(b";")?;
            return Some(Value::Null);
        }
        self.expect(b":")?;
        match tag {
            b'b' => match self.until(b';')? {
                b"0" => Some(Value::Bool(false)),
                b"1" => Some(Value::Bool(true)),
                _ => None,
            },
            b'i' => Some(Value::from(self.int(b';')?)),
            b'd' => {
                let float: f64 = std::str::from_utf8(self.until(b';')?).ok()?.parse().ok()?;
                Number::from_f64(float).map(Value::Number)
            }
            b's' => self.string().map(Value::String),
            b'a' => self.array(),
            _ => None,
        }
    }

    fn array(&mut self) -> Option<Value> {
        let count = usize::try_from(self.int(b':')?).ok()?;
        self.expect(b"{")?;
        let mut entries = Vec::with_capacity(count.min(1024));
        for _ in 0..count {
            let key = self.key()?;
            entries.push((key, self.value()?));
        }
        self.expect(b"}")?;

        let is_list = entries
            .iter()
            .enumerate()
            .all(|(index, (key, _))| matches!(key, Key::Int(int) if usize::try_from(*int) == Ok(index)));
        if is_list {
            return Some(Value::Array(entries.into_iter().map(|(_, value)| value).collect()));
        }

        Some(Value::Object(
            entries
                .into_iter()
                .map(|(key, value)| match key {
                    Key::Int(int) => (int.to_string(), value),
                    Key::String(string) => (string, value),
                })
                .collect::<Map<_, _>>(),
        ))
    }

    fn key(&mut self) -> Option<Key> {
        match self.bytes.get(self.at..self.at + 2)? {
            b"i:" => {
                self.at += 2;
                self.int(b';').map(Key::Int)
            }
            b"s:" => {
                self.at += 2;
                self.string().map(Key::String)
            }
            _ => None,
        }
    }

    /// The rest of `s:<length>:"<bytes>";` after `s:`.
    fn string(&mut self) -> Option<String> {
        let length = usize::try_from(self.int(b':')?).ok()?;
        self.expect(b"\"")?;
        let bytes = self.bytes.get(self.at..self.at.checked_add(length)?)?;
        self.at += length;
        self.expect(b"\";")?;
        String::from_utf8(bytes.to_vec()).ok()
    }

    fn int(&mut self, end: u8) -> Option<i64> {
        std::str::from_utf8(self.until(end)?).ok()?.parse().ok()
    }

    /// The bytes up to `end`, which is consumed.
    fn until(&mut self, end: u8) -> Option<&[u8]> {
        let start = self.at;
        let length = self.bytes[start..].iter().position(|&byte| byte == end)?;
        self.at = start + length + 1;
        Some(&self.bytes[start..start + length])
    }

    fn expect(&mut self, expected: &[u8]) -> Option<()> {
        let end = self.at.checked_add(expected.len())?;
        (self.bytes.get(self.at..end)? == expected).then(|| self.at = end)
    }
}

impl Store for EncyclopediaStore {
    async fn get(&self, key: &str) -> laravel::Result<Option<String>> {
        let stored: Option<String> = values()
            .filter(col("key").eq(self::key(key)))
            .filter(col("expiration").gt(now()))
            .value("value")
            .await?;

        match stored {
            Some(stored) => unserialize(&stored),
            None => Ok(None),
        }
    }

    async fn put(&self, key: &str, value: String, ttl: Duration) -> laravel::Result<()> {
        values()
            .upsert(
                values! { key: self::key(key), value: serialize(&value)?, expiration: expiration(ttl) },
                ["key"],
                ["value", "expiration"],
            )
            .await?;

        Ok(())
    }

    async fn add(&self, key: &str, value: String, ttl: Duration) -> laravel::Result<bool> {
        let key = self::key(key);
        values()
            .filter(col("key").eq(&key))
            .filter(col("expiration").le(now()))
            .delete()
            .await?;

        Ok(values()
            .insert_or_ignore(values! { key: key, value: serialize(&value)?, expiration: expiration(ttl) })
            .await?
            > 0)
    }

    async fn increment(&self, key: &str, by: i64) -> laravel::Result<Option<i64>> {
        let Some(current) = self.get(key).await? else {
            return Ok(None);
        };
        let current: i64 = current
            .parse()
            .map_err(|_| laravel::Error::msg(format!("the cached value of `{key}` isn't an integer")))?;
        let next = current
            .checked_add(by)
            .ok_or_else(|| laravel::Error::msg(format!("incrementing `{key}` overflows")))?;

        values()
            .filter(col("key").eq(self::key(key)))
            .update(values! { value: to_php(&Value::from(next)) })
            .await?;

        Ok(Some(next))
    }

    async fn forget(&self, key: &str) -> laravel::Result<bool> {
        let existed = self.get(key).await?.is_some();
        values().filter(col("key").eq(self::key(key))).delete().await?;

        Ok(existed)
    }

    /// Empties the table, PHP's entries included, as PHP's `DatabaseStore::flush()` does.
    async fn flush(&self) -> laravel::Result<()> {
        values().delete().await?;

        Ok(())
    }
}
