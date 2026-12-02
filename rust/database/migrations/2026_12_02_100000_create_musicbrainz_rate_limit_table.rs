// The one row both backends' MusicBrainz rate limiters share: when the next request may go out,
// in microseconds since the Unix epoch. PHP's migration of the same name creates the same table;
// both record that name in the shared `migrations` table, so whichever backend migrates second
// skips it.
use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("musicbrainz_rate_limit", |table| {
            table.tiny_integer("id").primary();
            table.big_integer("next_slot_at");
        })
        .await?;

    tx.query("INSERT INTO musicbrainz_rate_limit (id, next_slot_at) VALUES (1, 0)")
        .statement()
        .await?;

    Ok(())
}
