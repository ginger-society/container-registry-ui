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
use routes::SERVICE_PREFIX;



#[tokio::main]
async fn main() {
    dotenv().ok();

    println!("Starting server...");

    let prometheus = PrometheusMetrics::new();

    let server = rocket::build()
        .attach(prometheus.clone())
        .mount(
            format!("/{}/api", SERVICE_PREFIX),
            openapi_get_routes![
                routes::list_repos,
                routes::get_repo,
                routes::delete_repo,
            ],
        )
        .mount(
            format!("/{}/api-docs", SERVICE_PREFIX),
            make_swagger_ui(&SwaggerUIConfig {
                url: format!("/{}/api/openapi.json", SERVICE_PREFIX),
                ..Default::default()
            }),
        )
        .mount(format!("/{}/metrics", SERVICE_PREFIX), prometheus)
        .mount(format!("/{}", SERVICE_PREFIX), routes![routes::delete_tag, routes::repos_index, routes::repo_page, auth::handle_auth, auth::logout]);

    server.launch().await.expect("Failed to launch Rocket");
}