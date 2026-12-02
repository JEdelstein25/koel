//! `App\Values\EmbedOptions`: an embed's theme, layout and preview mode, which embed codes carry
//! encrypted in their URLs.
//!
//! PHP encrypts the options with `encrypt()`, which is Laravel's `Crypt::encrypt`: the
//! `serialize()` of the array, without its default values and with its keys sorted, sealed in
//! Laravel's AES-256-CBC payload. Embed codes on other sites hold those strings, so Rust reads
//! every value PHP wrote and writes values PHP reads: it serializes and unserializes the flat array
//! itself and seals it with `laravel::crypt::encrypt_string`, whose payloads are PHP's
//! (`tests/it/crypt.rs`). `tests/it/embed_options.rs` checks both directions against PHP.

use laravel::crypt::Encrypter;

use crate::enums::Edition;

const DEFAULT_THEME: &str = "classic";
const DEFAULT_LAYOUT: &str = "full";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmbedOptions {
    pub theme: String,
    pub layout: String,
    pub preview: bool,
}

impl Default for EmbedOptions {
    /// `EmbedOptions::make()`.
    fn default() -> Self {
        Self {
            theme: DEFAULT_THEME.to_owned(),
            layout: DEFAULT_LAYOUT.to_owned(),
            preview: false,
        }
    }
}

impl EmbedOptions {
    /// `EmbedOptions::make($theme, $layout, $preview)`: the theme and preview mode are Plus
    /// features, so Community gets the classic theme without preview whatever is asked.
    pub fn make(theme: impl Into<String>, layout: impl Into<String>, preview: bool, edition: Edition) -> Self {
        let mut options = Self {
            theme: theme.into(),
            layout: layout.into(),
            preview,
        };
        if edition.is_community() {
            options.theme = DEFAULT_THEME.to_owned();
            options.preview = false;
        }

        options
    }

    /// `EmbedOptions::fromEncrypted($encrypted)`, with the app's keys (`APP_KEY`, then
    /// `APP_PREVIOUS_KEYS`). Anything that doesn't decrypt to options gives the defaults.
    pub fn from_encrypted(encrypted: &str, edition: Edition) -> Self {
        Self::from_serialized(laravel::crypt::decrypt_string(encrypted).ok().as_deref(), edition)
    }

    /// [`from_encrypted`](Self::from_encrypted) with one encrypter.
    pub fn from_encrypted_with(encrypted: &str, encrypter: &Encrypter, edition: Edition) -> Self {
        Self::from_serialized(encrypter.decrypt_string(encrypted).ok().as_deref(), edition)
    }

    /// The options in a decrypted `serialize()`, as `fromEncrypted` reads them: `Arr::get` of each
    /// key with its default (all defaults when the value isn't an array), passed to the
    /// constructor, whose coercive typing turns an integer or bool into a string and a scalar into
    /// a bool. A value the constructor refuses (null, an array, an object) throws, and the whole
    /// value falls back to the defaults, as does anything `unserialize` can't read.
    fn from_serialized(serialized: Option<&str>, edition: Edition) -> Self {
        let read = || -> Option<Self> {
            let Value::Array(entries) = unserialize(serialized?)? else {
                return Some(Self::default());
            };
            let get = |key: &str| {
                entries
                    .iter()
                    .rev()
                    .find(|(name, _)| matches!(name, Key::Text(name) if name == key))
                    .map(|(_, value)| value)
            };

            Some(Self {
                theme: get("theme").map_or(Some(DEFAULT_THEME.to_owned()), Value::to_php_string)?,
                layout: get("layout").map_or(Some(DEFAULT_LAYOUT.to_owned()), Value::to_php_string)?,
                preview: get("preview").map_or(Some(false), Value::to_php_bool)?,
            })
        };
        let options = read().unwrap_or_default();

        Self::make(options.theme, options.layout, options.preview, edition)
    }

    /// `encrypt()`: the options without their defaults, keys sorted, serialized and encrypted with
    /// `APP_KEY`.
    pub fn encrypt(&self) -> laravel::Result<String> {
        laravel::crypt::encrypt_string(&self.serialize())
    }

    /// [`encrypt`](Self::encrypt) with one encrypter.
    pub fn encrypt_with(&self, encrypter: &Encrypter) -> laravel::Result<String> {
        Ok(encrypter.encrypt_string(&self.serialize())?)
    }

    /// The `serialize()` that `encrypt()` encrypts: `layout`, `preview` and `theme` (ksort's
    /// order), each only when it isn't its default.
    pub fn serialize(&self) -> String {
        let mut entries = Vec::new();
        if self.layout != DEFAULT_LAYOUT {
            entries.push(format!("{}{}", php_string("layout"), php_string(&self.layout)));
        }
        if self.preview {
            entries.push(format!("{}b:1;", php_string("preview")));
        }
        if self.theme != DEFAULT_THEME {
            entries.push(format!("{}{}", php_string("theme"), php_string(&self.theme)));
        }

        format!("a:{}:{{{}}}", entries.len(), entries.concat())
    }
}

/// `serialize()` of a string: its length in bytes, then the bytes.
fn php_string(value: &str) -> String {
    format!("s:{}:\"{value}\";", value.len())
}

/// The values `unserialize()` reads that the options can hold or must refuse.
#[derive(Debug)]
enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Array(Vec<(Key, Value)>),
}

#[derive(Debug)]
enum Key {
    Int(#[allow(dead_code)] i64),
    Text(String),
}

impl Value {
    /// The value passed to a `string` parameter in coercive mode, or `None` for a `TypeError`.
    /// Floats would be PHP's float-to-string, which no options value holds, so they count as
    /// refused.
    fn to_php_string(&self) -> Option<String> {
        match self {
            Self::Text(text) => Some(text.clone()),
            Self::Int(number) => Some(number.to_string()),
            Self::Bool(value) => Some(if *value { "1" } else { "" }.to_owned()),
            Self::Null | Self::Float(_) | Self::Array(_) => None,
        }
    }

    /// The value passed to a `bool` parameter in coercive mode, or `None` for a `TypeError`.
    fn to_php_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            Self::Int(number) => Some(*number != 0),
            Self::Float(number) => Some(*number != 0.0),
            Self::Text(text) => Some(!text.is_empty() && text != "0"),
            Self::Null | Self::Array(_) => None,
        }
    }
}

/// PHP's `unserialize()` for scalars and arrays of them. Objects, references and trailing bytes
/// give `None`, as do malformed values.
fn unserialize(serialized: &str) -> Option<Value> {
    let mut parser = Parser {
        input: serialized.as_bytes(),
        at: 0,
    };
    let value = parser.value()?;

    (parser.at == parser.input.len()).then_some(value)
}

struct Parser<'a> {
    input: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn value(&mut self) -> Option<Value> {
        let kind = self.byte()?;
        if kind == b'N' {
            self.expect(b";")?;
            return Some(Value::Null);
        }
        self.expect(b":")?;

        match kind {
            b'b' => match self.until(b';')? {
                "0" => Some(Value::Bool(false)),
                "1" => Some(Value::Bool(true)),
                _ => None,
            },
            b'i' => self.until(b';')?.parse().ok().map(Value::Int),
            b'd' => match self.until(b';')? {
                "INF" => Some(Value::Float(f64::INFINITY)),
                "-INF" => Some(Value::Float(f64::NEG_INFINITY)),
                "NAN" => Some(Value::Float(f64::NAN)),
                number => number.parse().ok().map(Value::Float),
            },
            b's' => self.text().map(Value::Text),
            b'a' => {
                let count: usize = self.until(b':')?.parse().ok()?;
                self.expect(b"{")?;
                let mut entries = Vec::with_capacity(count.min(16));
                for _ in 0..count {
                    let key = match self.value()? {
                        Value::Int(number) => Key::Int(number),
                        Value::Text(text) => Key::Text(text),
                        _ => return None,
                    };
                    entries.push((key, self.value()?));
                }
                self.expect(b"}")?;
                Some(Value::Array(entries))
            }
            _ => None,
        }
    }

    /// The rest of `s:<length>:"<bytes>";` after `s:`.
    fn text(&mut self) -> Option<String> {
        let length: usize = self.until(b':')?.parse().ok()?;
        self.expect(b"\"")?;
        let end = self.at.checked_add(length)?;
        let text = std::str::from_utf8(self.input.get(self.at..end)?).ok()?.to_owned();
        self.at = end;
        self.expect(b"\";")?;

        Some(text)
    }

    fn byte(&mut self) -> Option<u8> {
        let byte = *self.input.get(self.at)?;
        self.at += 1;
        Some(byte)
    }

    fn expect(&mut self, bytes: &[u8]) -> Option<()> {
        let end = self.at + bytes.len();
        (self.input.get(self.at..end)? == bytes).then(|| self.at = end)
    }

    /// The text up to `end`, skipping `end`.
    fn until(&mut self, end: u8) -> Option<&str> {
        let length = self.input.get(self.at..)?.iter().position(|&byte| byte == end)?;
        let text = std::str::from_utf8(&self.input[self.at..self.at + length]).ok()?;
        self.at += length + 1;
        Some(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_serializes_like_php() {
        assert_eq!(EmbedOptions::default().serialize(), "a:0:{}");
        assert_eq!(
            EmbedOptions::make("cat", "compact", true, Edition::Plus).serialize(),
            r#"a:3:{s:6:"layout";s:7:"compact";s:7:"preview";b:1;s:5:"theme";s:3:"cat";}"#
        );
        assert_eq!(
            EmbedOptions::make("ねこ", "full", false, Edition::Plus).serialize(),
            r#"a:1:{s:5:"theme";s:6:"ねこ";}"#
        );
    }

    #[test]
    fn it_reads_what_php_could_have_serialized() {
        let read = |serialized: &str| EmbedOptions::from_serialized(Some(serialized), Edition::Plus);

        assert_eq!(
            read(r#"a:3:{s:5:"theme";s:3:"cat";s:6:"layout";s:7:"compact";s:7:"preview";b:1;}"#),
            EmbedOptions::make("cat", "compact", true, Edition::Plus)
        );
        assert_eq!(
            read(r#"a:3:{s:5:"theme";i:7;s:7:"preview";s:1:"0";i:0;N;}"#),
            EmbedOptions::make("7", "full", false, Edition::Plus)
        );
        assert_eq!(
            read(r#"a:2:{s:5:"theme";b:1;s:7:"preview";d:0.5;}"#),
            EmbedOptions::make("1", "full", true, Edition::Plus)
        );
        // A null or an array where the constructor wants a scalar throws: all defaults.
        assert_eq!(
            read(r#"a:2:{s:6:"layout";s:7:"compact";s:5:"theme";N;}"#),
            EmbedOptions::default()
        );
        assert_eq!(read(r#"a:1:{s:7:"preview";a:0:{}}"#), EmbedOptions::default());
        // Not an array, or not a serialized value at all.
        assert_eq!(read(r#"s:3:"cat";"#), EmbedOptions::default());
        assert_eq!(read("cat"), EmbedOptions::default());
        assert_eq!(read(r#"a:1:{s:5:"theme";s:9:"cat";}"#), EmbedOptions::default());
        assert_eq!(read("a:0:{}junk"), EmbedOptions::default());
    }
}
