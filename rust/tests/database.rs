use laravel::db;
use laravel::testing::prelude::*;

#[laravel::test]
async fn the_connection_named_by_db_connection_answers(_app: Application) {
    let row = db::query!("SELECT 'koel' AS name").select_one().await.unwrap().unwrap();

    assert_eq!(row.try_get::<String>("name").unwrap(), "koel");
}
