//! `UserBuilder`: queries of `users`.

use laravel::db::{self, Builder, col};

use crate::models::{ACL_GUARD, Role};

/// spatie's `whereRole`: the users with one of `roles` (on the `api` guard, as spatie looks them up).
pub fn where_role<M>(query: Builder<M>, roles: &[Role]) -> Builder<M> {
    let names: Vec<&str> = roles.iter().map(|role| role.as_str()).collect();

    query.filter(db::exists(
        db::table("roles")
            .join("model_has_roles", col("roles.id").eq(col("model_has_roles.role_id")))
            .filter(col("users.id").eq(col("model_has_roles.model_id")))
            .filter(col("model_has_roles.model_type").eq("App\\Models\\User"))
            .filter(col("roles.name").is_in(names))
            .filter(col("roles.guard_name").eq(ACL_GUARD)),
    ))
}
