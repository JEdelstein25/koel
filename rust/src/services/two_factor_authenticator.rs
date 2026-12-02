//! Port of app/Services/Auth/TwoFactorAuthenticator.php and RecoveryCodeFactory.php: TOTP
//! two-factor authentication with recovery codes.
//!
//! TOTP is RobThree\Auth\TwoFactorAuth 3.0.3 with koel's settings (its defaults): SHA-1, six
//! digits, a 30-second period, 160-bit secrets of 32 base32 letters, and codes accepted one period
//! either side. It is a few lines over the `hmac` and `sha1` crates the app already pins, so it
//! reads PHP's secrets exactly as RobThree does. The secret and recovery codes are PHP's
//! `encrypted` and `encrypted:array` columns, so 2FA set up on either backend works on the other.

use hmac::{Hmac, KeyInit, Mac};
use laravel::model::update;
use sha1::Sha1;
use subtle::ConstantTimeEq;

use crate::helpers::php::rawurlencode;
use crate::models::{User, now};
use crate::services::security_notice_service;

const RECOVERY_CODE_COUNT: usize = 8;
const DIGITS: u32 = 6;
const PERIOD: i64 = 30;
const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// Gives the user a new, unconfirmed secret (dropping their recovery codes) and returns the
/// `otpauth://` URI the frontend shows as a QR code, issued by `APP_NAME`.
pub async fn enroll(user: &mut User) -> laravel::Result<String> {
    let secret = create_secret()?;

    update!(user {
        two_factor_secret: Some(secret.clone()),
        two_factor_confirmed_at: None,
        two_factor_recovery_codes: None::<Vec<String>>,
    })
    .await?;

    Ok(provisioning_uri(&user.email, &secret))
}

/// RobThree's `getQRText($label, $secret)`.
pub fn provisioning_uri(label: &str, secret: &str) -> String {
    format!(
        "otpauth://totp/{}?secret={}&issuer={}&period={PERIOD}&algorithm=SHA1&digits={DIGITS}",
        rawurlencode(label),
        rawurlencode(secret),
        rawurlencode(&laravel::config().app.name),
    )
}

/// Eight new recovery codes: `Str::random(32)` upper-cased, in groups of four.
pub fn generate_recovery_codes() -> Vec<String> {
    (0..RECOVERY_CODE_COUNT)
        .map(|_| group_by_four(&laravel::str::random(32).to_uppercase()))
        .collect()
}

/// Replaces the user's recovery codes and returns the new ones.
pub async fn regenerate_recovery_codes(user: &mut User) -> laravel::Result<Vec<String>> {
    let codes = generate_recovery_codes();
    update!(user {
        two_factor_recovery_codes: Some(codes.clone())
    })
    .await?;

    Ok(codes)
}

/// Turns two-factor on with these recovery codes and tells the user by mail.
pub async fn confirm(user: &mut User, recovery_codes: Vec<String>) -> laravel::Result<()> {
    update!(user {
        two_factor_recovery_codes: Some(recovery_codes),
        two_factor_confirmed_at: Some(now()),
    })
    .await?;
    security_notice_service::notify_two_factor_enabled(user).await;

    Ok(())
}

/// Whether the code is the user's current TOTP code or one of their recovery codes, which it
/// uses up.
pub async fn verify(user: &mut User, code: &str) -> laravel::Result<bool> {
    let secret = user.two_factor_secret.as_deref().filter(|secret| !secret.is_empty());
    if let Some(secret) = secret
        && verify_code(secret, code, unix_time())?
    {
        return Ok(true);
    }

    try_consume_recovery_code(user, code).await
}

/// Clears the secret, the recovery codes and the confirmation, and tells the user by mail.
pub async fn disable(user: &mut User) -> laravel::Result<()> {
    update!(user {
        two_factor_secret: None::<String>,
        two_factor_recovery_codes: None::<Vec<String>>,
        two_factor_confirmed_at: None,
    })
    .await?;
    security_notice_service::notify_two_factor_disabled(user).await;

    Ok(())
}

/// RobThree's `getCode($secret, $time)`. An error for a secret with a letter outside base32, as
/// RobThree throws.
pub fn code(secret: &str, time: i64) -> laravel::Result<String> {
    let key = base32_decode(secret).ok_or_else(|| laravel::Error::msg("Invalid base32 string"))?;
    let mut mac = Hmac::<Sha1>::new_from_slice(&key).expect("HMAC takes keys of any length");
    mac.update(&time.div_euclid(PERIOD).to_be_bytes());
    let hash = mac.finalize().into_bytes();

    let offset = usize::from(hash[hash.len() - 1] & 0x0F);
    let value = u32::from_be_bytes(hash[offset..offset + 4].try_into().expect("four bytes")) & 0x7FFF_FFFF;

    Ok(format!(
        "{:0width$}",
        value % 10u32.pow(DIGITS),
        width = DIGITS as usize
    ))
}

/// RobThree's `verifyCode($secret, $code)`: the code of the period before, at or after `time`,
/// compared in constant time.
fn verify_code(secret: &str, code: &str, time: i64) -> laravel::Result<bool> {
    let mut matched = false;
    for drift in -1..=1 {
        matched |= bool::from(
            self::code(secret, time + drift * PERIOD)?
                .as_bytes()
                .ct_eq(code.as_bytes()),
        );
    }

    Ok(matched)
}

/// Removes the first stored recovery code equal to the normalized code.
async fn try_consume_recovery_code(user: &mut User, code: &str) -> laravel::Result<bool> {
    let mut codes = user.two_factor_recovery_codes.as_deref().cloned().unwrap_or_default();
    let normalized = normalize_recovery_code(code);
    let Some(index) = codes.iter().position(|stored| *stored == normalized) else {
        return Ok(false);
    };

    codes.remove(index);
    update!(user {
        two_factor_recovery_codes: Some(codes)
    })
    .await?;

    Ok(true)
}

/// `Str::of($code)->replaceMatches('/\s+/', '')->split(4)->join(' ')`: PCRE's `\s` without the
/// `u` flag is ASCII whitespace, vertical tab included; it doesn't change case.
fn normalize_recovery_code(code: &str) -> String {
    let compact: String = code
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r'))
        .collect();

    group_by_four(&compact)
}

/// `Str::of($value)->split(4)->join(' ')` (`mb_str_split`, by characters).
fn group_by_four(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();

    chars
        .chunks(4)
        .map(|chunk| chunk.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join(" ")
}

/// RobThree's `createSecret()`: 32 random bytes, each masked to a base32 letter.
fn create_secret() -> laravel::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| laravel::Error::msg(error.to_string()))?;

    Ok(bytes
        .iter()
        .map(|byte| char::from(BASE32[usize::from(byte & 31)]))
        .collect())
}

/// RobThree's `base32Decode()`: `=` is skipped, the bits that don't fill a byte are dropped, and a
/// value shorter than one byte decodes to a single zero byte.
fn base32_decode(value: &str) -> Option<Vec<u8>> {
    let mut bits = String::new();
    for c in value.bytes() {
        if c == b'=' {
            continue;
        }
        let index = BASE32.iter().position(|letter| *letter == c)?;
        bits.push_str(&format!("{index:05b}"));
    }

    let whole = bits.len() - bits.len() % 8;
    if whole == 0 {
        return Some(vec![0]);
    }

    Some(
        bits.as_bytes()[..whole]
            .chunks(8)
            .map(|byte| u8::from_str_radix(std::str::from_utf8(byte).expect("binary digits"), 2).expect("eight bits"))
            .collect(),
    )
}

fn unix_time() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 6238's SHA-1 vectors (`12345678901234567890` in base32), cut to six digits.
    #[test]
    fn codes_match_rfc_6238() {
        let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        for (time, expected) in [(59, "287082"), (1_111_111_109, "081804"), (1_234_567_890, "005924")] {
            assert_eq!(code(secret, time).unwrap(), expected);
        }
        assert!(verify_code(secret, "287082", 59 + 30).unwrap());
        assert!(verify_code(secret, "287082", 59 - 30).unwrap());
        assert!(!verify_code(secret, "287082", 59 + 60).unwrap());
        assert!(code("not base32!", 0).is_err());
    }

    #[test]
    fn recovery_codes_normalize_as_php_does() {
        assert_eq!(normalize_recovery_code("ABCD EFGH"), "ABCD EFGH");
        assert_eq!(normalize_recovery_code(" AB\tCD\x0BEFGHI\n"), "ABCD EFGH I");
        assert_eq!(normalize_recovery_code("abcdefgh"), "abcd efgh");
        assert_eq!(normalize_recovery_code("ÄÖÜßABCD"), "ÄÖÜß ABCD");

        let codes = generate_recovery_codes();
        assert_eq!(codes.len(), 8);
        for code in codes {
            assert_eq!(code.len(), 39);
            assert!(
                code.split(' ').all(
                    |group| group.len() == 4 && group.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                )
            );
        }
    }
}
