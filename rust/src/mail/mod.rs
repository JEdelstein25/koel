//! Mailables, and the SMTP transport.

pub mod smtp;
pub mod users;

/// `mailer_configured()`: whether the default mailer delivers email, unlike `log` and `array`.
pub fn mailer_configured() -> bool {
    let mailer = &laravel::config().mail.default;

    !mailer.is_empty() && mailer != "log" && mailer != "array"
}
