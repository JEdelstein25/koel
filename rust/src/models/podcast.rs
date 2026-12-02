use laravel::model::{Changes, Draft, Faker, HasMany, Hooks, IntoCreate, create, factory, model};
use laravel::time::civil::DateTime;
use serde::{Deserialize, Deserializer, Serialize};

use super::{JsonText, Later, PodcastUser, Song, User, UuidKey, fake};

/// A podcast feed. Its subscribers are its [`PodcastUser`] rows.
#[model(hooks, morph = "podcast", searchable)]
pub struct Podcast {
    pub id: UuidKey,
    /// The feed's URL.
    #[search]
    pub url: String,
    /// The podcast's website.
    pub link: String,
    #[search]
    pub title: String,
    pub image: String,
    /// The channel metadata's author, which PHP indexes.
    #[search]
    pub author: Option<String>,
    #[search]
    pub description: String,
    pub categories: JsonText<Vec<Category>>,
    pub explicit: bool,
    pub language: String,
    pub metadata: JsonText<ChannelMetadata>,
    /// The user who added it.
    pub added_by: Option<i64>,
    pub last_synced_at: DateTime,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: Option<DateTime>,
    #[column("updated_at")]
    #[serde(rename = "updated_at")]
    pub updated: Option<DateTime>,

    #[has_many]
    pub subscriptions: HasMany<PodcastUser>,
    /// The episodes, which are songs with a `podcast_id`.
    #[has_many]
    pub episodes: HasMany<Song>,
}

/// database/factories/PodcastFactory.php, added by a new user.
#[factory(Podcast)]
pub struct PodcastFactory;

impl PodcastFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Podcast> {
        let categories = JsonText(vec![Category {
            text: "Technology".into(),
            sub_category: None,
        }]);
        let metadata = JsonText(ChannelMetadata {
            locked: fake.boolean(50),
            guid: Some(fake.uuid().to_string()),
            author: Some(fake.name()),
            copyright: Some(fake.sentence()),
            txts: Vec::new(),
            fundings: Vec::new(),
            kind: Some(PodcastType::Episodic),
            complete: fake.boolean(50),
        });

        create!(Podcast {
            title: fake.sentence(),
            description: fake.paragraph(),
            image: fake::image_url(fake),
            link: fake.url(),
            url: fake.unique().url(),
            author: fake.name(),
            categories,
            explicit: fake.boolean(50),
            language: (*fake.pick(&["en", "de", "fr", "es", "it", "nl", "pt", "sv"])).to_owned(),
            metadata,
            added_by: Later::new(async { Ok(Some(User::factory().create().await?.id)) }),
            last_synced_at: super::now(),
            ..
        })
    }
}

impl Hooks for Podcast {
    async fn creating(podcast: &mut Draft<Self>) -> laravel::Result<()> {
        super::stamp_new(podcast, Self::created, Self::updated);

        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if !changes.has(Self::updated) {
            self.updated = Some(super::now());
        }

        Ok(())
    }
}

/// An iTunes category, which may have a subcategory (Poddle's `Category`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Category {
    pub text: String,
    #[serde(default)]
    pub sub_category: Option<Box<Category>>,
}

/// The channel details a feed gives besides its title and description (Poddle's
/// `ChannelMetadata`). Missing keys take Poddle's defaults.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelMetadata {
    pub locked: bool,
    pub guid: Option<String>,
    pub author: Option<String>,
    pub copyright: Option<String>,
    pub txts: Vec<Txt>,
    pub fundings: Vec<Funding>,
    #[serde(rename = "type", deserialize_with = "podcast_type")]
    pub kind: Option<PodcastType>,
    pub complete: bool,
}

/// A `<podcast:txt>` element.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Txt {
    pub content: String,
    #[serde(default)]
    pub purpose: Option<String>,
}

/// A `<podcast:funding>` element.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Funding {
    pub url: String,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PodcastType {
    Episodic,
    Serial,
}

/// `PodcastType::tryFrom`: a type Poddle doesn't know reads as none.
fn podcast_type<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<PodcastType>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;

    Ok(value.and_then(|value| PodcastType::deserialize(value).ok()))
}
