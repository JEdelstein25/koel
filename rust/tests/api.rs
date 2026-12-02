use laravel::testing::prelude::*;

#[laravel::test]
async fn the_api_answers_ping(app: Application) {
    app.get("/api/ping").await.assert_ok();
}
