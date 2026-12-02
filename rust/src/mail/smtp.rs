//! The `smtp` mailer's transport, which Laravel Rust doesn't ship.
//!
//! It follows the PHP app's Symfony transport: port 465 uses implicit TLS, and any other port
//! upgrades with STARTTLS when the server offers it and stays plain when it doesn't. PHP ignores
//! `MAIL_ENCRYPTION`, so this does too. It signs in only when `MAIL_USERNAME` is set.

use laravel::config::Env;
use laravel::mail::{Address, Email, SentMessage, Transport};
use lettre::address::Envelope;
use lettre::transport::smtp::AsyncSmtpTransport;
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::transport::smtp::extension::ClientId;
use lettre::{AsyncTransport, Tokio1Executor};

/// The `smtp` mailer's settings, from config/mail.php's `mailers.smtp`.
#[derive(Clone, Debug)]
pub struct SmtpSettings {
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    /// The name sent with `EHLO`, from `MAIL_EHLO_DOMAIN`.
    pub local_domain: Option<String>,
}

impl SmtpSettings {
    pub fn from_env(env: &Env) -> Self {
        Self {
            host: env.get("MAIL_HOST").unwrap_or_else(|| "smtp.mailgun.org".into()),
            port: env.get("MAIL_PORT").unwrap_or(587),
            username: env.get("MAIL_USERNAME"),
            password: env.get("MAIL_PASSWORD"),
            local_domain: env.get("MAIL_EHLO_DOMAIN"),
        }
    }
}

pub struct SmtpTransport {
    client: AsyncSmtpTransport<Tokio1Executor>,
}

impl SmtpTransport {
    pub fn new(settings: &SmtpSettings) -> laravel::Result<Self> {
        let tls = TlsParameters::new(settings.host.clone()).map_err(fail)?;
        let tls = if settings.port == 465 {
            Tls::Wrapper(tls)
        } else {
            Tls::Opportunistic(tls)
        };

        let mut builder = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&settings.host)
            .port(settings.port)
            .tls(tls);
        if let Some(username) = settings.username.clone() {
            builder = builder.credentials(Credentials::new(
                username,
                settings.password.clone().unwrap_or_default(),
            ));
        }
        if let Some(domain) = settings.local_domain.clone() {
            builder = builder.hello_name(ClientId::Domain(domain));
        }

        Ok(Self {
            client: builder.build(),
        })
    }
}

impl Transport for SmtpTransport {
    async fn send(&self, email: &Email) -> laravel::Result<SentMessage> {
        let recipients = email
            .to()
            .iter()
            .chain(email.cc())
            .chain(email.bcc())
            .map(envelope_address)
            .collect::<laravel::Result<Vec<_>>>()?;
        let envelope = Envelope::new(Some(envelope_address(email.from())?), recipients).map_err(fail)?;

        let response = self
            .client
            .send_raw(&envelope, &email.to_mime().await?)
            .await
            .map_err(fail)?;

        // The server's reply, such as `2.0.0 Ok: queued as 4dXYz`, names its queue ID.
        Ok(response.first_line().map(SentMessage::new).unwrap_or_default())
    }
}

/// SMTP envelopes need ASCII domains.
fn envelope_address(address: &Address) -> laravel::Result<lettre::Address> {
    address.clone().into_ascii().email().parse().map_err(fail)
}

fn fail(error: impl std::error::Error + Send + Sync + 'static) -> laravel::Error {
    laravel::Error::new(500, error)
}
