use laravel::model::{BelongsTo, Changes, Draft, Faker, HasMany, Hooks, IntoCreate, create, factory, model, update};
use laravel::time::civil::DateTime;

use crate::helpers::{TestableIdentifier, Ulid};
use crate::models::{User, now};

/// A row of `organizations` (app/Models/Organization.php), keyed by a lowercase ULID.
#[model(hooks)]
pub struct Organization {
    pub id: String,
    pub owner_id: Option<i64>,
    pub name: String,
    pub slug: Option<String>,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[belongs_to(foreign_key = "owner_id")]
    pub owner: BelongsTo<Option<User>>,
    #[has_many]
    pub users: HasMany<User>,
}

impl Organization {
    pub const DEFAULT_SLUG: &str = "koel";

    /// The default organization, created when it's missing.
    pub async fn default_organization() -> laravel::Result<Organization> {
        Organization::first_or_create(
            Organization::slug.eq(Self::DEFAULT_SLUG),
            create!(Organization {
                id: Ulid::generate(),
                name: "Koel",
                ..
            }),
        )
        .await
    }

    pub fn owned_by(&self, user: &User) -> bool {
        self.owner_id == Some(user.id)
    }

    /// Makes `user` the owner, unless the organization has one.
    pub async fn claim_ownership(&mut self, user: &User) -> laravel::Result<()> {
        if self.owner_id.is_some() {
            return Ok(());
        }

        update!(self { owner_id: user.id }).await
    }
}

/// database/factories/OrganizationFactory.php.
#[factory(Organization)]
pub struct OrganizationFactory;

impl OrganizationFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Organization> {
        create!(Organization {
            id: Ulid::generate(),
            name: fake.company(),
            slug: Ulid::generate(),
            ..
        })
    }
}

impl Hooks for Organization {
    async fn creating(organization: &mut Draft<Self>) -> laravel::Result<()> {
        let now = now();
        organization.set(Organization::created, Some(now));
        organization.set(Organization::updated, Some(now));
        Ok(())
    }

    async fn updating(&mut self, _: &Changes<Self>) -> laravel::Result<()> {
        self.updated = Some(now());
        Ok(())
    }
}
