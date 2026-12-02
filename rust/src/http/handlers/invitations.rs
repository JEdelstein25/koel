//! `UserInvitationController`: managers invite users by email and revoke invitations; invitees
//! look up and accept theirs, without signing in.

use laravel::http::{NoContent, Request, Response};
use laravel::prelude::*;
use laravel::validation::{InvalidInput, Rule, Rules, ValidatesRequest};
use serde_json::{Value, json};

use crate::http::errors::unauthenticated;
use crate::http::handlers::users::{role_rules, validated_role};
use crate::http::{QueryParam, query_param, resources};
use crate::models::User;
use crate::policies::UserPolicy;
use crate::rules::{Uncompromised, UniqueUserEmail};
use crate::services::authentication_service as auth;
use crate::services::user_invitation_service::{self as invitations, InvitationNotFound};

/// `InviteUserRequest`. `emails` itself may be missing, which invites no one.
#[laravel::input]
pub struct InviteUsers {
    #[validate(each(required, email, UniqueUserEmail::new().already_registered()))]
    emails: Option<Vec<String>>,
    #[validate(required)]
    role: Option<Value>,
}

impl ValidatesRequest for InviteUsers {
    async fn authorize(request: &Request) -> laravel::Result<bool> {
        request.authenticated().await
    }

    async fn rules(&self, request: &Request, rules: Rules) -> laravel::Result<Rules> {
        role_rules(request, rules).await
    }
}

/// `RevokeUserInvitationRequest`: the email may not belong to another organization's user.
#[laravel::input]
pub struct RevokeInvitation {
    #[validate(required, email)]
    email: Option<String>,
}

impl ValidatesRequest for RevokeInvitation {
    async fn authorize(request: &Request) -> laravel::Result<bool> {
        request.authenticated().await
    }

    async fn rules(&self, request: &Request, rules: Rules) -> laravel::Result<Rules> {
        let user: User = request.user().await?.ok_or_else(unauthenticated)?;

        Ok(rules.field(
            "email",
            [Rule::custom(
                UniqueUserEmail::new().outside_organization(&user.organization_id),
            )],
        ))
    }
}

/// `AcceptUserInvitationRequest`.
#[laravel::input]
#[validate(anyone)]
pub struct AcceptInvitation {
    #[validate(required)]
    name: Option<String>,
    #[validate(required)]
    token: Option<String>,
    #[validate(bail, required, password, Uncompromised)]
    password: Option<String>,
}

/// `POST api/invitations`: invites each email with the role, and answers the invitees.
pub async fn invite(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let input: InviteUsers = request.validate().await?;
    user.authorize(UserPolicy::manage, ()).await?;

    let invitees = invitations::invite(
        &input.emails.unwrap_or_default(),
        validated_role(input.role.as_ref())?,
        &user,
    )
    .await?;
    let mut data = Vec::with_capacity(invitees.len());
    for invitee in &invitees {
        data.push(resources::user_prospect(invitee).await?);
    }

    Ok(crate::http::php_json(&data.into()))
}

/// `GET api/invitations?token=`: the invitee a token names (`GetUserInvitationRequest`).
pub async fn show(request: Request) -> laravel::Result<Response> {
    let token = match query_param(&request, "token") {
        QueryParam::Text(token) => token,
        QueryParam::Array => return invalid("token", "The token must be a string."),
        QueryParam::Missing | QueryParam::Null => return invalid("token", "The token field is required."),
    };

    match invitations::get_user_prospect_by_token(&token).await {
        Ok(invitee) => Ok(crate::http::php_json(&resources::user_prospect(&invitee).await?)),
        Err(error) => not_found_unless_other(error),
    }
}

/// `POST api/invitations/accept`: sets the invitee's name and password, and signs them in.
pub async fn accept(Valid(input): Valid<AcceptInvitation>) -> laravel::Result<Response> {
    let password = input.password.unwrap_or_default();
    let user = match invitations::accept(
        &input.token.unwrap_or_default(),
        &input.name.unwrap_or_default(),
        &password,
    )
    .await
    {
        Ok(user) => user,
        Err(error) => return not_found_unless_other(error),
    };

    // `AuthenticationService::login`: an accepted invitee has neither two-factor nor a deletion.
    let Some(user) = auth::authenticate(&user.email, &password).await? else {
        laravel::abort!(401, "Invalid credentials");
    };

    Ok(crate::http::php_json(&json!(auth::log_user_in(&user).await?)))
}

/// `DELETE api/invitations`: deletes the invited user with the email.
pub async fn revoke(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let input: RevokeInvitation = request.validate().await?;
    user.authorize(UserPolicy::manage, ()).await?;

    match invitations::revoke_by_email(&input.email.unwrap_or_default()).await {
        Ok(()) => Ok(NoContent.into_response()),
        Err(error) => not_found_unless_other(error),
    }
}

fn not_found_unless_other<T>(error: laravel::Error) -> laravel::Result<T> {
    if error.is::<InvitationNotFound>() {
        laravel::abort!(404, "The invitation token is invalid.");
    }

    Err(error)
}

fn invalid<T>(field: &str, message: &str) -> laravel::Result<T> {
    let mut errors = InvalidInput::new();
    errors.add(field, message);

    Err(errors.into())
}
