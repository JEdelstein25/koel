//! `UserController`: managing the users of the organization, on `api/users` and its `api/user`
//! alias.
//!
//! As in PHP, a form request validates before the controller authorizes, so invalid input gets a
//! 422 even from someone who may not manage users.

use laravel::http::{Request, Response, StatusCode};
use laravel::prelude::*;
use laravel::validation::{Rule, Rules, ValidatesRequest};
use serde_json::Value;

use crate::http::errors::{route_model_not_found, unauthenticated};
use crate::http::resources;
use crate::models::User;
use crate::policies::UserPolicy;
use crate::repositories::users;
use crate::rules::{AvailableRole, Uncompromised, UniqueUserEmail, UserCanManageRole};
use crate::services::license;
use crate::services::organization_service;
use crate::services::user_service::{self, UserCreateData, UserProspectUpdateDenied, UserUpdateData};

/// `UserStoreRequest`.
#[laravel::input]
pub struct StoreUser {
    #[validate(required)]
    name: Option<String>,
    #[validate(required, email, UniqueUserEmail::new())]
    email: Option<String>,
    #[validate(bail, required, password, Uncompromised)]
    password: Option<String>,
    #[validate(required)]
    role: Option<Value>,
}

impl ValidatesRequest for StoreUser {
    async fn authorize(request: &Request) -> laravel::Result<bool> {
        request.authenticated().await
    }

    async fn rules(&self, request: &Request, rules: Rules) -> laravel::Result<Rules> {
        role_rules(request, rules).await
    }
}

/// `UserUpdateRequest`: the password is optional, and the user's own email isn't taken.
#[laravel::input]
pub struct UpdateUser {
    #[validate(required)]
    name: Option<String>,
    #[validate(required, email)]
    email: Option<String>,
    #[validate(password, Uncompromised)]
    password: Option<String>,
    #[validate(required)]
    role: Option<Value>,
}

impl ValidatesRequest for UpdateUser {
    async fn authorize(request: &Request) -> laravel::Result<bool> {
        request.authenticated().await
    }

    async fn rules(&self, request: &Request, rules: Rules) -> laravel::Result<Rules> {
        let target = users::get_one_by_public_id(request.route("user").unwrap_or_default()).await?;
        let rules = rules.field("email", [Rule::custom(UniqueUserEmail::new().ignore(target.id))]);

        role_rules(request, rules).await
    }
}

/// `ValidatesRole::roleRule()` after `required`: a role the edition offers and the current user
/// may give.
pub(crate) async fn role_rules(request: &Request, rules: Rules) -> laravel::Result<Rules> {
    let user: User = request.user().await?.ok_or_else(unauthenticated)?;

    Ok(rules.field(
        "role",
        [
            Rule::custom(AvailableRole(license::edition().await?)),
            Rule::custom(UserCanManageRole(user.role().await?)),
        ],
    ))
}

/// The role a validated form names.
pub(crate) fn validated_role(role: Option<&Value>) -> laravel::Result<crate::models::Role> {
    role.and_then(Value::as_str).unwrap_or_default().parse()
}

/// `GET api/users`: the users of the current user's organization.
pub async fn index(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    user.authorize(UserPolicy::manage, ()).await?;

    let members = User::with_acl(User::query())
        .filter(User::organization_id.eq(user.organization_id.as_str()))
        .get()
        .await?;
    let mut data = Vec::with_capacity(members.len());
    for member in &members {
        data.push(resources::user(member, &user).await?);
    }

    Ok(crate::http::php_json(&data.into()))
}

/// `POST api/users`: creates a user in the current user's organization (201).
pub async fn store(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let input: StoreUser = request.validate().await?;
    user.authorize(UserPolicy::manage, ()).await?;

    let created = user_service::create_user(
        UserCreateData {
            name: input.name.unwrap_or_default(),
            email: input.email.unwrap_or_default(),
            password: input.password,
            role: validated_role(input.role.as_ref())?,
        },
        organization_service::current_organization(Some(&user)).await?,
    )
    .await?;

    Ok(crate::http::php_json(&resources::user(&created, &user).await?).with_status(StatusCode::CREATED))
}

/// `PUT`/`PATCH api/users/{user}`: updates another user of the organization.
pub async fn update(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(target) = User::with_acl(User::query())
        .filter(User::public_id.eq(id.as_str()))
        .first()
        .await?
    else {
        return route_model_not_found(&request, "User", &id);
    };
    let input: UpdateUser = request.validate().await?;
    user.authorize(UserPolicy::update, &target).await?;

    let data = UserUpdateData {
        name: input.name.unwrap_or_default(),
        email: input.email.unwrap_or_default(),
        password: input.password,
        role: Some(validated_role(input.role.as_ref())?),
    };
    match user_service::update_user(target, data).await {
        Ok(updated) => Ok(crate::http::php_json(&resources::user(&updated, &user).await?)),
        Err(error) if error.is::<UserProspectUpdateDenied>() => {
            laravel::abort!(403, "Cannot update a user prospect.")
        }
        Err(error) => Err(error),
    }
}

/// `DELETE api/users/{user}`: schedules the deletion of another user of the organization (204).
pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(target) = User::first_where(User::public_id.eq(id.as_str())).await? else {
        return route_model_not_found(&request, "User", &id);
    };
    user.authorize(UserPolicy::destroy, &target).await?;

    user_service::schedule_user_deletion(target).await?;

    Ok(StatusCode::NO_CONTENT.into_response())
}
