//! Laravel's `Password::uncompromised()`, part of koel's production password rules: the password
//! must not appear in Have I Been Pwned's leaked passwords.

use laravel::http::client;
use laravel::time::ToSpan as _;
use laravel::validation::{Field, RuleError, ValidationRule};
use sha1::{Digest, Sha1};

/// Rejects a password that Have I Been Pwned's range API lists, as Laravel's `NotPwnedVerifier`
/// does: only in production (koel's `Password::defaults()`), and a failed lookup accepts it.
pub struct Uncompromised;

impl ValidationRule for Uncompromised {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        let Some(password) = field.value.and_then(|value| value.as_str()) else {
            return Ok(());
        };
        if laravel::config().app.env.to_string() != "production" || !pwned(password).await {
            return Ok(());
        }

        Err(field.reject("The given :attribute has appeared in a data leak. Please choose a different :attribute."))
    }
}

async fn pwned(password: &str) -> bool {
    let hash: String = Sha1::digest(password.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    let (prefix, suffix) = hash.split_at(5);

    let response = client::get(format!("https://api.pwnedpasswords.com/range/{prefix}"))
        .header("add-padding", "true")
        .timeout(30.seconds())
        .await;
    let Ok(response) = response.inspect_err(|error| tracing::warn!(%error, "Have I Been Pwned didn't answer")) else {
        return false;
    };
    if !response.successful() {
        return false;
    }

    response.text().lines().any(|line| {
        line.trim().split_once(':').is_some_and(|(hash, count)| {
            hash.eq_ignore_ascii_case(suffix) && count.trim().parse::<u64>().is_ok_and(|count| count > 0)
        })
    })
}
