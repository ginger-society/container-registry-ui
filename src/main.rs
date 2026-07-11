// src/main.rs
#[macro_use]
extern crate rocket;

use dotenv::dotenv;
use rocket_okapi::openapi_get_routes;
use rocket_okapi::swagger_ui::{make_swagger_ui, SwaggerUIConfig};
use rocket_prometheus::PrometheusMetrics;

mod extractors;
mod registry;
mod routes;
mod auth;

#[tokio::main]
async fn main() {
    dotenv().ok();

    println!("Starting server...");

    let prometheus = PrometheusMetrics::new();

    let server = rocket::build()
        .attach(prometheus.clone())
        .mount(
            "/api",
            openapi_get_routes![
                routes::list_repos,
                routes::get_repo,
                routes::delete_repo,
            ],
        )
        .mount(
            "/api-docs",
            make_swagger_ui(&SwaggerUIConfig {
                url: "/api/openapi.json".to_string(),
                ..Default::default()
            }),
        )
        .mount("/metrics", prometheus)
        .mount("/", routes![routes::delete_tag, routes::repos_index, routes::repo_page, auth::handle_auth, auth::logout]);

    server.launch().await.expect("Failed to launch Rocket");
}