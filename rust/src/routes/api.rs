use laravel::prelude::*;

pub fn routes(route: &mut Router) {
    route.get("/ping", async || StatusCode::OK);
}
