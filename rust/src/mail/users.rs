//! The account emails of app/Mail and the password reset email of AuthServiceProvider, with
//! the views in resources/views/emails/users.
//!
//! PHP builds each email when the queue worker sends it; Laravel Rust renders it when it is
//! queued, so the constructors load what the views need, such as the organization's brand name.

use crate::helpers::client_url;
use crate::hooks::{Filter, apply_filters};
use crate::models::{Organization, User};
use crate::services::setting_service;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use laravel::mail::Mailable;

/// How long a password reset link lasts, config/auth.php's `passwords.users.expire`.
pub const PASSWORD_RESET_EXPIRES_IN_MINUTES: i64 = 60;

/// The brand name of `SettingService::getBranding` for the organization: its branding's name on
/// Plus, the app name on Community.
pub async fn brand_name(organization_id: &str) -> laravel::Result<String> {
    let organization = Organization::find_or_fail(organization_id.to_owned()).await?;

    Ok(setting_service::get_branding(&organization).await?.name)
}

/// `UserInvite`: sent to the invitee's address.
#[derive(Mailable)]
#[mail(subject = "Invitation to join {brand}", view = "emails.users.invite")]
pub struct UserInvite {
    pub invitee: User,
    pub inviter_name: String,
    pub url: String,
    pub brand: String,
}

impl UserInvite {
    pub async fn new(invitee: User) -> laravel::Result<Self> {
        let inviter_id = invitee
            .invited_by_id
            .ok_or_else(|| laravel::Error::msg("an invitee always has an inviter"))?;
        let inviter = User::find_or_fail(inviter_id).await?;
        let url = client_url(&format!(
            "invitation/accept/{}",
            invitee.invitation_token.as_deref().unwrap_or_default()
        ));
        let url = apply_filters(Filter::INVITATION_URL, url, &invitee).await;

        Ok(Self {
            brand: brand_name(&invitee.organization_id).await?,
            inviter_name: inviter.name,
            url,
            invitee,
        })
    }
}

/// `ResetPassword::toMailUsing` in AuthServiceProvider: the link carries `base64(email|token)`.
#[derive(Mailable)]
#[mail(subject = "Reset your {brand} password", view = "emails.users.reset-password")]
pub struct ResetPassword {
    pub user: User,
    pub url: String,
    pub expires_in_minutes: i64,
    pub brand: String,
}

impl ResetPassword {
    pub async fn new(user: User, token: &str) -> laravel::Result<Self> {
        let payload = STANDARD.encode(format!("{}|{token}", user.email));
        let url = client_url(&format!("reset-password/{payload}"));

        Ok(Self {
            brand: brand_name(&user.organization_id).await?,
            url: apply_filters(Filter::PASSWORD_RESET_URL, url, &user).await,
            expires_in_minutes: PASSWORD_RESET_EXPIRES_IN_MINUTES,
            user,
        })
    }
}

/// `ConfirmEmailChange`: sent to the new address.
#[derive(Mailable)]
#[mail(
    subject = "Confirm your new email address",
    view = "emails.users.confirm-email-change"
)]
pub struct ConfirmEmailChange {
    pub user: User,
    pub new_email: String,
    pub url: String,
    pub brand: String,
}

impl ConfirmEmailChange {
    pub async fn new(user: User, new_email: String, confirmation_url: String) -> laravel::Result<Self> {
        Ok(Self {
            brand: brand_name(&user.organization_id).await?,
            user,
            new_email,
            url: confirmation_url,
        })
    }
}

/// `EmailChangeRequested`: sent to the current address.
#[derive(Mailable)]
#[mail(
    subject = "Your email address is being changed",
    view = "emails.users.email-change-requested"
)]
pub struct EmailChangeRequested {
    pub user: User,
    pub new_email: String,
    pub brand: String,
}

impl EmailChangeRequested {
    pub async fn new(user: User, new_email: String) -> laravel::Result<Self> {
        Ok(Self {
            brand: brand_name(&user.organization_id).await?,
            user,
            new_email,
        })
    }
}

/// `EmailChanged`: sent to both the previous and the new address.
#[derive(Mailable)]
#[mail(subject = "Your email address was changed", view = "emails.users.email-changed")]
pub struct EmailChanged {
    pub user: User,
    pub previous_email: String,
    pub new_email: String,
    pub brand: String,
}

impl EmailChanged {
    pub async fn new(user: User, previous_email: String, new_email: String) -> laravel::Result<Self> {
        Ok(Self {
            brand: brand_name(&user.organization_id).await?,
            user,
            previous_email,
            new_email,
        })
    }
}

/// `PasswordChanged`, a security notice.
#[derive(Mailable)]
#[mail(subject = "Your password was changed", view = "emails.users.password-changed")]
pub struct PasswordChanged {
    pub user: User,
    pub brand: String,
}

/// `TwoFactorEnabled`, a security notice.
#[derive(Mailable)]
#[mail(
    subject = "Two-factor authentication was turned on",
    view = "emails.users.two-factor-enabled"
)]
pub struct TwoFactorEnabled {
    pub user: User,
    pub brand: String,
}

/// `TwoFactorDisabled`, a security notice.
#[derive(Mailable)]
#[mail(
    subject = "Two-factor authentication was turned off",
    view = "emails.users.two-factor-disabled"
)]
pub struct TwoFactorDisabled {
    pub user: User,
    pub brand: String,
}

macro_rules! notice_constructor {
    ($($notice:ident),*) => {$(
        impl $notice {
            pub async fn new(user: User) -> laravel::Result<Self> {
                Ok(Self {
                    brand: brand_name(&user.organization_id).await?,
                    user,
                })
            }
        }
    )*};
}

notice_constructor!(PasswordChanged, TwoFactorEnabled, TwoFactorDisabled);
