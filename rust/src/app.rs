use std::sync::Arc;

use laravel::Application;
use laravel::foundation::ApplicationBuilder;
use laravel::validation::PasswordRule;

use crate::hooks::{Action, HookRegistry};
use crate::mail::smtp::{SmtpSettings, SmtpTransport};
use crate::services::integrations::encyclopedia_service::{ConfiguredEncyclopedia, Encyclopedia};
use crate::services::license::{LicenseService, LicenseStatus};
use crate::{cache, config, error_reporting, http, jobs, logging, media, models, routes};

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_migrations(laravel::db::migrations!("database/migrations"))
        .with_routing(|routing, config| {
            let (api_config, web_config, proxy_config) = (config.clone(), config.clone(), config.clone());
            routing
                .api(move |route| routes::api::routes(route, &api_config))
                .routes(move |route| routes::web::routes(route, &web_config))
                .routes(http::subsonic::routes)
                .routes(move |route| http::proxy::routes(route, &proxy_config))
                .health("/up");
        })
        .with_middleware(http::middleware::configure)
        .with_errors(http::errors::configure)
        .with_config(error_reporting::export_traces)
        .with_logging(|logging, config| {
            logging::configure(logging, config);
            if let Some(layer) = error_reporting::layer(config) {
                logging.layer(layer);
            }
        })
        .with_views(|views, _| {
            // The footer year of koel's emails, PHP's `date('Y')`.
            views.minijinja(|environment| {
                environment.add_function("year", || laravel::now().year());
            });
        })
        .with_events(|events, _| {
            models::writes::listen(events);
            media::scanning::completion::listen(events);
            crate::events::listen(events);
        })
        .with_services(|app| {
            // koel's `Password::defaults()`; production adds `uncompromised()` (`app::rules`)...
            app.instance(if app.config().app.env.to_string() == "production" {
                PasswordRule::min(10).letters().numbers().symbols()
            } else {
                PasswordRule::min(6)
            });
            // Plugin hooks (`app::hooks`): one registry per application, empty until something registers.
            app.instance(HookRegistry::new());
            // `app::services::license::edition()` and the Plus gate read the real license.
            app.singleton_as(async |_| Ok(Arc::new(LicenseService) as Arc<dyn LicenseStatus>));
            // `EncyclopediaService`'s encyclopedia: Last.fm, else MusicBrainz, else nothing.
            app.singleton_as(async |_| Ok(Arc::new(ConfiguredEncyclopedia) as Arc<dyn Encyclopedia>));
            app.cache()
                .extend(cache::ENCYCLOPEDIA, async |_, _| Ok(cache::EncyclopediaStore));
            app.mail().extend("smtp", async |_, mailer| {
                SmtpTransport::new(mailer.settings::<SmtpSettings>()?)
            });
            app.queue()
                .extend("database", jobs::database::Jobs::connect)
                .extend("beanstalkd", async |_, _| -> laravel::Result<jobs::database::Jobs> {
                    Err(laravel::Error::msg(
                        "koel's Rust backend has no beanstalkd queue driver; set QUEUE_CONNECTION to sync, database, redis or sqs",
                    ))
                });
        })
        .booted(async |app| {
            config::search::log_driver(app.config().section::<config::search::Scout>());
            config::broadcasting::log_unsupported(&app.config().broadcasting);
            if let Ok(hooks) = app.resolve::<HookRegistry>().await {
                hooks.do_action(Action::APPLICATION_BOOTED, &());
            }
        })
}

pub fn create() -> Application {
    configure().create()
}
