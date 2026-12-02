//! Port of app/Services/UserInvitationService.php: inviting users by email, and the invitees
//! looking up, accepting or losing their invitation.

use std::fmt;

use laravel::db;
use laravel::mail;
use laravel::model::{create, update};
use laravel::time::SignedDuration;

use crate::helpers::{TestableIdentifier, Uuid};
use crate::mail::users::UserInvite;
use crate::models::{Role, User, now};
use crate::repositories::users;
use crate::services::license;

/// PHP's `InvitationNotFoundException`: no invitation has the token or email, or it expired.
#[derive(Debug)]
pub struct InvitationNotFound;

impl fmt::Display for InvitationNotFound {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("The invitation token is invalid.")
    }
}

impl std::error::Error for InvitationNotFound {}

/// Invites each email into the invitor's organization with the role, in one transaction, and
/// queues each invitee their `UserInvite`.
pub async fn invite(emails: &[String], role: Role, invitor: &User) -> laravel::Result<Vec<User>> {
    role.assert_available(license::edition().await?)?;

    db::transaction(async |_| {
        let mut invitees = Vec::with_capacity(emails.len());
        for email in emails {
            invitees.push(invite_one(email, role, invitor).await?);
        }

        Ok(invitees)
    })
    .await
}

async fn invite_one(email: &str, role: Role, invitor: &User) -> laravel::Result<User> {
    // PHP's hashed cast hashes the empty password too.
    let invitee = create!(User {
        name: "",
        email,
        password: "",
        organization_id: invitor.organization_id.clone(),
        invited_by_id: invitor.id,
        invitation_token: Uuid::generate(),
        invited_at: now(),
    })
    .await?;

    invitee.sync_role(role).await?;
    mail::to(email).queue(UserInvite::new(invitee.clone()).await?).await?;

    Ok(invitee)
}

/// The invited user with this token, invited within the last `INVITATION_LIFETIME_DAYS` days.
pub async fn get_user_prospect_by_token(token: &str) -> laravel::Result<User> {
    let invited_since = now() - SignedDuration::from_hours(24 * User::INVITATION_LIFETIME_DAYS);

    User::with_acl(User::query())
        .filter(User::invitation_token.eq(token))
        .filter(User::invited_at.ge(invited_since))
        .first()
        .await?
        .ok_or_else(|| InvitationNotFound.into())
}

/// Deletes the invited user with this email; anyone else is `InvitationNotFound`.
pub async fn revoke_by_email(email: &str) -> laravel::Result<()> {
    match users::find_one_by_email(email).await? {
        Some(user) if user.is_prospect() => user.delete().await,
        _ => Err(InvitationNotFound.into()),
    }
}

/// Turns the invitation into an account with this name and password.
pub async fn accept(token: &str, name: &str, password: &str) -> laravel::Result<User> {
    let mut user = get_user_prospect_by_token(token).await?;

    update!(user {
        name: name,
        password: password,
        invitation_token: None,
        invitation_accepted_at: Some(now()),
    })
    .await?;

    Ok(user)
}
