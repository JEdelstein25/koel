use laravel::Application;
use laravel::foundation::ApplicationBuilder;

use crate::mail::smtp::{SmtpSettings, SmtpTransport};
use crate::{http, routes};

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_migrations(laravel::db::migrations!("database/migrations"))
        .with_routing(|routing, _| {
            routing.api(routes::api::routes).health("/up");
        })
        .with_middleware(http::middleware::configure)
        .with_errors(http::errors::configure)
        .with_services(|app| {
            app.mail().extend("smtp", async |_, mailer| {
                SmtpTransport::new(mailer.settings::<SmtpSettings>()?)
            });
        })
}

pub fn create() -> Application {
    configure().create()
}
