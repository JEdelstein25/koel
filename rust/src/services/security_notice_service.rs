//! Port of app/Services/SecurityNoticeService.php: tells a user that their password or
//! two-factor setting changed.

use laravel::mail::{self, Mailable};

use crate::mail::mailer_configured;
use crate::mail::users::{PasswordChanged, TwoFactorDisabled, TwoFactorEnabled};
use crate::models::User;

pub async fn notify_password_changed(user: &User) {
    send_notice(user, PasswordChanged::new(user.clone())).await;
}

pub async fn notify_two_factor_enabled(user: &User) {
    send_notice(user, TwoFactorEnabled::new(user.clone())).await;
}

pub async fn notify_two_factor_disabled(user: &User) {
    send_notice(user, TwoFactorDisabled::new(user.clone())).await;
}

/// Queues the notice only when a mailer is configured, and reports a failure instead of
/// failing the change that caused it.
async fn send_notice<M: Mailable>(user: &User, notice: impl Future<Output = laravel::Result<M>>) {
    if !mailer_configured() {
        return;
    }

    let queued = async { mail::to(user.email.as_str()).queue(notice.await?).await }.await;
    if let Err(error) = queued {
        laravel::report(error);
    }
}
