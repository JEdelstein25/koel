use laravel::config::mail::{Mail, MailerConfig};
use laravel::config::{self, Env};
use laravel::mail::Address;

use crate::config::queue::RUST_QUEUE;
use crate::mail::smtp::SmtpSettings;

/// Reads koel's `MAIL_*` keys with config/mail.php's defaults. The `smtp` mailer sends through
/// [`SmtpTransport`](crate::mail::smtp::SmtpTransport); `array` only logs.
#[config::section]
fn mail(env: &Env) -> Mail {
    let mut mail = Mail::from_env(env);
    mail.default = env.get("MAIL_MAILER").unwrap_or_else(|| "smtp".into());
    mail.from = Address::new(
        env.get::<String>("MAIL_FROM_ADDRESS")
            .unwrap_or_else(|| "hello@example.com".into()),
    )
    .with_name(env.get::<String>("MAIL_FROM_NAME").unwrap_or_else(|| "Example".into()));

    mail.add_mailer(
        "smtp",
        MailerConfig::custom("smtp").settings(SmtpSettings::from_env(env)),
    )
    .add_mailer("array", MailerConfig::Log);

    // Queued email joins the Rust queue, never PHP's, whatever `MAIL_QUEUE` says.
    mail.queue = Some(RUST_QUEUE.into());

    mail
}
