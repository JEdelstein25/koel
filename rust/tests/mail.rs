//! Sends through the `smtp` mailer to Mailpit (SMTP on 127.0.0.1:1025, API on 8025) and reads the
//! email back from Mailpit's API.

use laravel::http::client;
use laravel::mail::{self, Address, Message};
use laravel::testing::prelude::*;
use serde_json::Value;

const MAILPIT: &str = "http://127.0.0.1:8025/api/v1";

fn app_with_mailpit() -> Application {
    app::testing::configure()
        .with_envs([
            ("MAIL_MAILER", "smtp"),
            ("MAIL_HOST", "127.0.0.1"),
            ("MAIL_PORT", "1025"),
            ("MAIL_USERNAME", "koel"),
            ("MAIL_PASSWORD", "secret"),
            ("MAIL_FROM_ADDRESS", "koel@example.com"),
            ("MAIL_FROM_NAME", "Koel Music"),
        ])
        .create()
}

#[laravel::test(app = app_with_mailpit)]
async fn smtp_delivers_html_and_text_to_mailpit(_app: Application) -> laravel::Result<()> {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let subject = format!("Welcome to Koel, Zoë {nonce}");

    mail::to(Address::new("listener@example.com").with_name("Lis Tener"))
        .cc("friend@example.com")
        .bcc("audit@example.com")
        .send(
            Message::new()
                .subject(&subject)
                .html("<p>Your <strong>library</strong> is ready.</p>")
                .text("Your library is ready."),
        )
        .await?;

    let found: Value = client::get(format!("{MAILPIT}/search"))
        .query([("query", format!("subject:\"{subject}\""))])
        .await?
        .json()?;
    let messages = found["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1, "{found}");
    let id = messages[0]["ID"].as_str().unwrap();

    let email: Value = client::get(format!("{MAILPIT}/message/{id}")).await?.json()?;
    let addresses = |field: &str| -> Vec<String> {
        email[field]
            .as_array()
            .unwrap()
            .iter()
            .map(|address| address["Address"].as_str().unwrap().to_owned())
            .collect()
    };

    assert_eq!(email["Subject"], subject);
    assert_eq!(email["From"]["Address"], "koel@example.com");
    assert_eq!(email["From"]["Name"], "Koel Music");
    assert_eq!(email["To"][0]["Name"], "Lis Tener");
    assert_eq!(addresses("To"), ["listener@example.com"]);
    assert_eq!(addresses("Cc"), ["friend@example.com"]);
    assert_eq!(addresses("Bcc"), ["audit@example.com"]);
    assert_eq!(email["Text"].as_str().unwrap().trim(), "Your library is ready.");
    assert_eq!(
        email["HTML"].as_str().unwrap().trim(),
        "<p>Your <strong>library</strong> is ready.</p>"
    );

    Ok(())
}
