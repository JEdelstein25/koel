use laravel::config::mail::{Mail, MailerConfig};
use laravel::config::{self, Env};
use laravel::mail::Address;

/// Reads koel's `MAIL_*` keys with config/mail.php's defaults. The `smtp` mailer logs each email
/// until the custom SMTP transport replaces it...
#[config::section]
fn mail(env: &Env) -> Mail {
    let mut mail = Mail::from_env(env);
    mail.default = env.get("MAIL_MAILER").unwrap_or_else(|| "smtp".into());
    mail.from = Address::new(
        env.get::<String>("MAIL_FROM_ADDRESS")
            .unwrap_or_else(|| "hello@example.com".into()),
    )
    .with_name(env.get::<String>("MAIL_FROM_NAME").unwrap_or_else(|| "Example".into()));

    mail.add_mailer("smtp", MailerConfig::Log)
        .add_mailer("array", MailerConfig::Log);

    mail
}
