//! `UpdateAlbumDetails` and `UpdateArtistDetails`.

use async_trait::async_trait;
use laravel::auth::Authorizable;
use laravel::db::col;
use serde_json::{Value, json};

use super::{request, tool};
use crate::ai::Tool;
use crate::ai::result::Outcome;
use crate::helpers::php;
use crate::models::{Album, Artist};
use crate::policies::{AlbumPolicy, ArtistPolicy};
use crate::services::album_service::{self, AlbumUpdateData};
use crate::services::artist_service::{self, ArtistUpdateData};
use crate::services::license;

tool!(UpdateAlbumDetails);

#[async_trait]
impl Tool for UpdateAlbumDetails {
    fn name(&self) -> &str {
        "UpdateAlbumDetails"
    }

    fn description(&self) -> String {
        "Update album details such as name or release year. Use this when the user wants to rename an album or change its release year.".to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "The current name (or partial name) of the album to update",
                },
                "name": {
                    "type": "string",
                    "description": "The new name for the album. Omit to keep the current name.",
                },
                "year": {
                    "type": "integer",
                    "description": "The release year of the album. Omit to keep the current value.",
                },
            },
            "required": ["query"],
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        let query = arguments.get("query").map_or(Ok(String::new()), request::string)?;
        let user = &self.context.user;

        let Some(mut album) = Album::query()
            .filter(col("name").eq(&query))
            .filter(col("user_id").eq(user.id))
            .first()
            .await?
        else {
            return Ok(format!("No album matching \"{query}\" found in your library."));
        };

        if !user.can(AlbumPolicy::update, &album).await? {
            return Ok(format!("You don't have permission to update \"{}\".", album.name()));
        }

        // `AlbumUpdateData::make(name: $request['name'] ?? $album->name, year: ...)`; the year
        // keeps the album's unless the key is there, null included, which clears it.
        let name = arguments
            .get("name")
            .filter(|name| !name.is_null())
            .map_or_else(|| Ok(album.name()), request::string)?;
        let year = arguments
            .get("year")
            .map(year_option)
            .transpose()?
            .unwrap_or(album.year);

        album_service::update_album(
            &mut album,
            AlbumUpdateData {
                name,
                year,
                ..Default::default()
            },
        )
        .await?
        .map_err(|_| laravel::Error::msg(album_service::NAME_CONFLICT.to_owned()))?;

        self.parts.result.set(Outcome::UpdateAlbum { album: album.clone() });

        // PHP reports the changes before the conflict an update can raise, and its `$album` here
        // is the updated one; a year the `(int)` cast of PHP leaves as given prints as it came.
        let mut changes = Vec::new();
        if request::isset(arguments, "name").is_some() {
            let name = arguments.get("name").map_or(String::new(), request::text);
            changes.push(format!("name to \"{name}\""));
        }

        if arguments.get("year").is_some() {
            let year = arguments.get("year").expect("checked above");
            if php::truthy_value(year) {
                changes.push(format!("year to {}", request::text(year)));
            } else {
                changes.push("removed the release year".to_owned());
            }
        }

        if changes.is_empty() {
            return Ok(format!("No changes were made to \"{}\".", album.name()));
        }

        Ok(format!("Updated \"{}\": {}.", album.name(), changes.join(", ")))
    }
}

/// The `?int` parameter `AlbumUpdateData::make` takes: null stays null, and what weak typing
/// coerces coerces. What PHP's `TypeError` refuses is `Err`.
fn year_option(value: &Value) -> laravel::Result<Option<i32>> {
    let year = super::request::whole_number(value)?;

    Ok(i32::try_from(year).ok())
}

tool!(UpdateArtistDetails);

#[async_trait]
impl Tool for UpdateArtistDetails {
    fn name(&self) -> &str {
        "UpdateArtistDetails"
    }

    fn description(&self) -> String {
        "Rename an artist. Use this when the user wants to change an artist's name.".to_owned()
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "current_name": {
                    "type": "string",
                    "description": "The current name (or partial name) of the artist to update",
                },
                "new_name": { "type": "string", "description": "The new name for the artist" },
            },
            "required": ["current_name", "new_name"],
        })
    }

    async fn handle(&self, arguments: &Value) -> laravel::Result<String> {
        let current_name = arguments
            .get("current_name")
            .map_or(Ok(String::new()), request::string)?;
        let new_name = arguments.get("new_name").map_or(Ok(String::new()), request::string)?;
        let user = &self.context.user;

        let Some(mut artist) = Artist::query()
            .filter(col("name").eq(&current_name))
            .filter(col("user_id").eq(user.id))
            .first()
            .await?
        else {
            return Ok(format!("No artist matching \"{current_name}\" found in your library."));
        };

        if !user.can(ArtistPolicy::update, &artist).await? {
            return Ok(format!("You don't have permission to update \"{}\".", artist.name()));
        }

        let old_name = artist.name();
        artist_service::update_artist(
            &mut artist,
            ArtistUpdateData {
                name: new_name.clone(),
                ..Default::default()
            },
            license::edition().await?,
        )
        .await?
        .map_err(|_| laravel::Error::msg(artist_service::NAME_CONFLICT.to_owned()))?;

        self.parts.result.set(Outcome::UpdateArtist { artist: artist.clone() });

        Ok(format!("Renamed \"{old_name}\" to \"{new_name}\"."))
    }
}
