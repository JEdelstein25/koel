//! The CBOR decoding WebAuthn needs (spomky-labs/cbor-php's `Decoder`, which webauthn-lib uses):
//! attestation objects, credential public keys and extension maps. Definite and indefinite lengths,
//! tags and simple values are read; nothing here encodes.

/// A decoded CBOR data item.
#[derive(Clone, Debug, PartialEq)]
pub enum Cbor {
    Unsigned(u64),
    /// A negative integer, `-1 - n` for the encoded `n`.
    Negative(i128),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<Cbor>),
    Map(Vec<(Cbor, Cbor)>),
    Tag(u64, Box<Cbor>),
    Bool(bool),
    Null,
    Undefined,
    Float(f64),
    Simple(u8),
}

impl Cbor {
    /// The integer value of an integer item.
    pub fn as_int(&self) -> Option<i128> {
        match self {
            Cbor::Unsigned(n) => Some(i128::from(*n)),
            Cbor::Negative(n) => Some(*n),
            _ => None,
        }
    }

    /// The value of the map entry whose key is the integer `key`.
    pub fn int_entry(&self, key: i128) -> Option<&Cbor> {
        let Cbor::Map(entries) = self else { return None };

        entries
            .iter()
            .find(|(k, _)| k.as_int() == Some(key))
            .map(|(_, value)| value)
    }

    /// The value of the map entry whose key is the text `key`.
    pub fn text_entry(&self, key: &str) -> Option<&Cbor> {
        let Cbor::Map(entries) = self else { return None };

        entries
            .iter()
            .find(|(k, _)| matches!(k, Cbor::Text(text) if text == key))
            .map(|(_, value)| value)
    }
}

/// Malformed or truncated CBOR.
#[derive(Debug)]
pub struct Malformed;

/// Decodes the item at the start of `input`, returning it and how many bytes it took.
pub fn decode(input: &[u8]) -> Result<(Cbor, usize), Malformed> {
    let mut reader = Reader { input, position: 0 };
    let item = reader.item(0)?;

    Ok((item, reader.position))
}

/// Decodes `input`, which must hold exactly one item.
pub fn decode_all(input: &[u8]) -> Result<Cbor, Malformed> {
    let (item, read) = decode(input)?;

    if read == input.len() { Ok(item) } else { Err(Malformed) }
}

/// Nesting deeper than this is refused rather than risking the stack.
const MAX_DEPTH: usize = 64;

struct Reader<'a> {
    input: &'a [u8],
    position: usize,
}

enum Length {
    Definite(u64),
    Indefinite,
}

impl Reader<'_> {
    fn take(&mut self, count: usize) -> Result<&[u8], Malformed> {
        let end = self.position.checked_add(count).ok_or(Malformed)?;
        let bytes = self.input.get(self.position..end).ok_or(Malformed)?;
        self.position = end;

        Ok(bytes)
    }

    fn byte(&mut self) -> Result<u8, Malformed> {
        Ok(self.take(1)?[0])
    }

    fn argument(&mut self, info: u8) -> Result<Length, Malformed> {
        let read = |reader: &mut Self, count: usize| -> Result<u64, Malformed> {
            Ok(reader
                .take(count)?
                .iter()
                .fold(0u64, |n, byte| n << 8 | u64::from(*byte)))
        };

        Ok(match info {
            0..=23 => Length::Definite(u64::from(info)),
            24 => Length::Definite(read(self, 1)?),
            25 => Length::Definite(read(self, 2)?),
            26 => Length::Definite(read(self, 4)?),
            27 => Length::Definite(read(self, 8)?),
            31 => Length::Indefinite,
            _ => return Err(Malformed),
        })
    }

    fn definite(&mut self, info: u8) -> Result<u64, Malformed> {
        match self.argument(info)? {
            Length::Definite(n) => Ok(n),
            Length::Indefinite => Err(Malformed),
        }
    }

    fn is_break(&mut self) -> Result<bool, Malformed> {
        if *self.input.get(self.position).ok_or(Malformed)? == 0xff {
            self.position += 1;
            return Ok(true);
        }

        Ok(false)
    }

    fn chunks(&mut self, major: u8, info: u8) -> Result<Vec<u8>, Malformed> {
        match self.argument(info)? {
            Length::Definite(n) => Ok(self.take(usize::try_from(n).map_err(|_| Malformed)?)?.to_vec()),
            Length::Indefinite => {
                let mut bytes = Vec::new();
                while !self.is_break()? {
                    let head = self.byte()?;
                    if head >> 5 != major {
                        return Err(Malformed);
                    }
                    let n = self.definite(head & 0x1f)?;
                    bytes.extend_from_slice(self.take(usize::try_from(n).map_err(|_| Malformed)?)?);
                }

                Ok(bytes)
            }
        }
    }

    fn item(&mut self, depth: usize) -> Result<Cbor, Malformed> {
        if depth > MAX_DEPTH {
            return Err(Malformed);
        }
        let head = self.byte()?;
        let (major, info) = (head >> 5, head & 0x1f);

        Ok(match major {
            0 => Cbor::Unsigned(self.definite(info)?),
            1 => Cbor::Negative(-1 - i128::from(self.definite(info)?)),
            2 => Cbor::Bytes(self.chunks(2, info)?),
            3 => Cbor::Text(String::from_utf8(self.chunks(3, info)?).map_err(|_| Malformed)?),
            4 => {
                let mut items = Vec::new();
                match self.argument(info)? {
                    Length::Definite(n) => {
                        for _ in 0..n {
                            items.push(self.item(depth + 1)?);
                        }
                    }
                    Length::Indefinite => {
                        while !self.is_break()? {
                            items.push(self.item(depth + 1)?);
                        }
                    }
                }
                Cbor::Array(items)
            }
            5 => {
                let mut entries = Vec::new();
                match self.argument(info)? {
                    Length::Definite(n) => {
                        for _ in 0..n {
                            entries.push((self.item(depth + 1)?, self.item(depth + 1)?));
                        }
                    }
                    Length::Indefinite => {
                        while !self.is_break()? {
                            entries.push((self.item(depth + 1)?, self.item(depth + 1)?));
                        }
                    }
                }
                Cbor::Map(entries)
            }
            6 => Cbor::Tag(self.definite(info)?, Box::new(self.item(depth + 1)?)),
            _ => match info {
                20 => Cbor::Bool(false),
                21 => Cbor::Bool(true),
                22 => Cbor::Null,
                23 => Cbor::Undefined,
                24 => Cbor::Simple(self.byte()?),
                25 => {
                    let bytes = self.take(2)?;
                    Cbor::Float(half_to_f64(u16::from_be_bytes([bytes[0], bytes[1]])))
                }
                26 => Cbor::Float(f64::from(f32::from_be_bytes(
                    self.take(4)?.try_into().map_err(|_| Malformed)?,
                ))),
                27 => Cbor::Float(f64::from_be_bytes(self.take(8)?.try_into().map_err(|_| Malformed)?)),
                0..=19 => Cbor::Simple(info),
                _ => return Err(Malformed),
            },
        })
    }
}

/// IEEE 754 half precision.
fn half_to_f64(half: u16) -> f64 {
    let exponent = i32::from((half >> 10) & 0x1f);
    let mantissa = f64::from(half & 0x3ff);
    let value = match exponent {
        0 => mantissa * 2f64.powi(-24),
        31 if mantissa == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        _ => (1.0 + mantissa / 1024.0) * 2f64.powi(exponent - 15),
    };

    if half & 0x8000 == 0 { value } else { -value }
}
