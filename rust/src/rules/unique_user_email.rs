//! `Rule::unique('users', 'email')` as koel's user and invitation forms use it: no user has the
//! email, leaving out the user being updated (`->ignore($id)`) or the users of the current
//! organization (`->whereNot('organization_id', ..)`). The comparison follows the column's
//! collation, as PHP's query does.

use laravel::db::{self, col};
use laravel::validation::{Field, Message, RuleError, ValidationRule};

#[derive(Default)]
pub struct UniqueUserEmail {
    ignore_id: Option<i64>,
    outside_organization: Option<String>,
    already_registered: bool,
}

impl UniqueUserEmail {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn ignore(mut self, user_id: i64) -> Self {
        self.ignore_id = Some(user_id);
        self
    }

    /// Only users of other organizations count.
    pub fn outside_organization(mut self, organization_id: &str) -> Self {
        self.outside_organization = Some(organization_id.to_owned());
        self
    }

    /// `InviteUserRequest`'s message: "The email :input is already registered."
    pub fn already_registered(mut self) -> Self {
        self.already_registered = true;
        self
    }
}

impl ValidationRule for UniqueUserEmail {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        let Some(email) = field.value.and_then(|value| value.as_str()) else {
            return Ok(());
        };

        let mut query = db::table("users").filter(col("email").eq(email));
        if let Some(id) = self.ignore_id {
            query = query.filter(col("id").ne(id));
        }
        if let Some(organization_id) = &self.outside_organization {
            query = query.filter(col("organization_id").ne(organization_id.as_str()));
        }
        if !query.exists().await? {
            return Ok(());
        }

        Err(if self.already_registered {
            RuleError::invalid(format!("The email {email} is already registered."))
        } else {
            field.reject(Message::new("The :attribute has already been taken."))
        })
    }
}
