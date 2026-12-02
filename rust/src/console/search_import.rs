//! `koel:search:import`: app/Console/Commands/ImportSearchableEntitiesCommand.php, which runs
//! `scout:import` for each searchable model.
//!
//! Rust searches with Laravel Rust's `database` engine whatever `SCOUT_DRIVER` says
//! (`config::search`), which reads the tables and keeps no index, so there is nothing to import:
//! PHP's `scout:import` on Scout's `database` driver likewise walks the rows without writing
//! anything. The command names each model in PHP's order and says so.

use laravel::console::{Console, command};

use super::output::ArtisanOutput;

/// PHP's `SEARCHABLE_ENTITIES`, in order.
const SEARCHABLE_ENTITIES: [&str; 5] = ["Song", "Album", "Artist", "Playlist", "Podcast"];

/// Import all searchable entities into the search engine.
#[command("koel:search:import")]
pub async fn search_import(console: &mut Console) -> laravel::Result<()> {
    for entity in SEARCHABLE_ENTITIES {
        console.info_line(format!(
            "`{entity}`: the `database` search engine reads the table directly, so there's nothing to import."
        ));
    }

    Ok(())
}
