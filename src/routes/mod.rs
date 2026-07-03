// src/routes.rs
use ginger_shared_rs::rocket_utils::Claims;
use rocket::http::Status;
use rocket::serde::json::Json;
use rocket_okapi::openapi;
use serde_json::Value;

use crate::extractors::RegistryToken;
use crate::registry::RegistryClient;


use askama::Template;
use rocket::http::{ContentType};
use rocket::response::{self, Responder};
use rocket::{Request, Response};
use std::io::Cursor;
use std::path::PathBuf;


pub struct LayerView {
    pub digest: String,
    pub size: String,
}

pub struct TagView {
    pub name: String,
    pub is_oci: bool,
    pub architecture: String,
    pub os: String,
    pub created: Option<String>,
    pub base_image: String,
    pub total_size: String,
    pub digest: String,
    pub layers: Vec<LayerView>,
}

pub struct RepoListItem {
    pub name: String,
    pub tags: Vec<String>,
}


use rocket::form::Form;
use rocket::response::Redirect;

#[derive(rocket::FromForm)]
pub struct DeleteTagForm {
    pub repo: String,
    pub digest: String,
}



pub const SERVICE_PREFIX: &str = "registry-ui";

pub enum PageOrRedirect<T> {
    Page(T),
    Redirect(rocket::response::Redirect),
}

impl<'r, T: Responder<'r, 'static>> Responder<'r, 'static> for PageOrRedirect<T> {
    fn respond_to(self, req: &'r Request<'_>) -> response::Result<'static> {
        match self {
            PageOrRedirect::Page(t) => t.respond_to(req),
            PageOrRedirect::Redirect(r) => r.respond_to(req),
        }
    }
}

/// Mounted as a fixed path (not under the <repo_path..> wildcard) so it
/// can't collide with repo_page — GET and POST are distinct route tables
/// in Rocket regardless of path overlap, but keeping this as its own
/// static segment avoids any ambiguity with repo names that could
/// theoretically be "delete".
#[post("/delete", data = "<form>")]
pub async fn delete_tag(form: Form<DeleteTagForm>, token: RegistryToken, cookies: &rocket::http::CookieJar<'_>) -> PageOrRedirect<Redirect> {
    if let Err(redirect) = crate::auth::require_auth(cookies, &format!("/{}/{}", SERVICE_PREFIX, form.repo)) {
        return PageOrRedirect::Redirect(redirect);
    }

    let mut client = RegistryClient::new(token.0);
    if let Err(e) = client.delete_image(&form.repo, &form.digest).await {
        eprintln!("delete_image failed for '{}' @ '{}': {:#}", form.repo, form.digest, e);
    }

    PageOrRedirect::Page(Redirect::to(format!("/{}/{}", SERVICE_PREFIX, form.repo)))
}

#[derive(Template)]
#[template(path = "index.html")]
pub struct ReposIndexTemplate {
    pub repos: Vec<RepoListItem>,
}

impl<'r> Responder<'r, 'static> for ReposIndexTemplate {
    fn respond_to(self, _req: &'r Request<'_>) -> response::Result<'static> {
        let html = self.render().map_err(|_| Status::InternalServerError)?;
        Response::build()
            .header(ContentType::HTML)
            .sized_body(html.len(), Cursor::new(html))
            .ok()
    }
}

#[get("/")]
pub async fn repos_index(token: RegistryToken, cookies: &rocket::http::CookieJar<'_>) -> PageOrRedirect<ReposIndexTemplate> {

    if let Err(redirect) = crate::auth::require_auth(cookies, &format!("/{}/", SERVICE_PREFIX)) {
        return PageOrRedirect::Redirect(redirect);
    }

    let mut client = RegistryClient::new(token.0);
    let catalog = match client.get_images(300).await {
        Ok(c) => c,
        Err(e) => {
            eprintln!("get_images failed: {:#}", e);
            return PageOrRedirect::Page(ReposIndexTemplate { repos: vec![] });
        }
    };

    let mut names = catalog.repositories.unwrap_or_default();
    names.sort();

    let mut repos = Vec::new();
    for name in names {
        let mut tags = match client.get_image_tags(&name, 300).await {
            Ok(t) => t.tags.unwrap_or_default(),
            Err(e) => {
                eprintln!("get_image_tags failed for '{}': {:#}", name, e);
                vec![]
            }
        };
        tags.sort();
        repos.push(RepoListItem { name, tags });
    }

    PageOrRedirect::Page(ReposIndexTemplate { repos })
}

#[derive(Template)]
#[template(path = "repo.html")]
pub struct RepoTemplate {
    pub repo_name: Option<String>,
    pub tags: Vec<TagView>,
}

// Manual Responder — avoids pulling in an extra (often unmaintained)
// askama-rocket glue crate for what's a two-line wrap.
impl<'r> Responder<'r, 'static> for RepoTemplate {
    fn respond_to(self, _req: &'r Request<'_>) -> response::Result<'static> {
        let html = self.render().map_err(|_| Status::InternalServerError)?;
        Response::build()
            .header(ContentType::HTML)
            .sized_body(html.len(), Cursor::new(html))
            .ok()
    }
}

fn format_size(bytes: u64) -> String {
    format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
}

/// No Claims guard here deliberately: a browser page navigation can't set
/// custom headers, so the page itself stays open the way index.html always
/// was in the old app (served with no auth check). Only RegistryToken is
/// used, which falls back to the access_token cookie — same trust boundary
/// as before, just resolved server-side now instead of via client fetch().
#[get("/<repo_path..>", rank = 10)]
pub async fn repo_page(repo_path: PathBuf, token: RegistryToken, cookies: &rocket::http::CookieJar<'_>) -> PageOrRedirect<RepoTemplate> {
    let repo = repo_path.to_string_lossy().replace('\\', "/");

    if let Err(redirect) = crate::auth::require_auth(cookies, &format!("/{}/{}", SERVICE_PREFIX, repo)) {
        return PageOrRedirect::Redirect(redirect);
    }

    let mut client = RegistryClient::new(token.0);

    let tags_data = match client.get_image_tags(&repo, 300).await {
        Ok(t) => t,
        Err(_) => return PageOrRedirect::Page(RepoTemplate { repo_name: Some(repo), tags: vec![] }),
    };

    let mut tag_names = tags_data.tags.clone().unwrap_or_default();
    tag_names.sort();

    let mut views = Vec::new();
    for tag in tag_names {
        if let Ok(manifest) = client.get_manifest(&tags_data.name, &tag).await {
            let layers: Vec<LayerView> = manifest
                .get("layers")
                .and_then(|l| l.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|l| {
                            let digest = l.get("digest")?.as_str()?.to_string();
                            let size = l.get("size")?.as_u64().unwrap_or(0);
                            Some(LayerView { digest, size: format_size(size) })
                        })
                        .collect()
                })
                .unwrap_or_default();

            let total: u64 = manifest
                .get("layers")
                .and_then(|l| l.as_array())
                .map(|arr| arr.iter().filter_map(|l| l.get("size")?.as_u64()).sum())
                .unwrap_or(0);

            let info = manifest.get("info");
            let architecture = info
                .and_then(|i| i.get("architecture"))
                .and_then(|v| v.as_str())
                .unwrap_or("N/A")
                .to_string();
            let os = info
                .and_then(|i| i.get("os"))
                .and_then(|v| v.as_str())
                .unwrap_or("N/A")
                .to_string();
            let created = info
                .and_then(|i| i.get("created"))
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let is_oci = manifest
                .get("mediaType")
                .and_then(|v| v.as_str())
                .map(|s| s.contains("oci"))
                .unwrap_or(false);
            let digest = manifest
                .get("digest")
                .and_then(|v| v.as_str())
                .unwrap_or("N/A")
                .to_string();

            views.push(TagView {
                name: tag,
                is_oci,
                architecture: architecture.clone(),
                os,
                created,
                base_image: architecture,
                total_size: format_size(total),
                digest,
                layers,
            });
        }
    }

    PageOrRedirect::Page(RepoTemplate { repo_name: Some(repo), tags: views })
}

#[openapi()]
#[get("/repos?<tags>")]
pub async fn list_repos(_claims: Claims, token: RegistryToken, tags: Option<bool>) -> Result<Json<Value>, Status> {
    let mut client = RegistryClient::new(token.0);
    let catalog = client.get_images(300).await.map_err(|_| Status::InternalServerError)?;

    let mut repos: Vec<Value> = catalog
        .repositories
        .unwrap_or_default()
        .into_iter()
        .map(|name| serde_json::json!({ "name": name }))
        .collect();
    repos.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));

    if tags.unwrap_or(false) {
        for repo in repos.iter_mut() {
            let name = repo["name"].as_str().unwrap_or_default().to_string();
            match client.get_image_tags(&name, 300).await {
                Ok(t) => {
                    let mut list = t.tags.unwrap_or_default();
                    list.sort();
                    repo["tags"] = serde_json::json!(list);
                }
                Err(_) => repo["tags"] = Value::Null,
            }
        }
    }

    Ok(Json(serde_json::json!(repos)))
}

#[openapi()]
#[get("/repos/<name>?<full>")]
pub async fn get_repo(_claims: Claims, token: RegistryToken, name: String, full: Option<bool>) -> Result<Json<Value>, Status> {
    let mut client = RegistryClient::new(token.0);
    let tags_data = client.get_image_tags(&name, 300).await.map_err(|e| {
        eprintln!("get_image_tags failed for '{}': {:#}", name, e);
        Status::InternalServerError
    })?;
    
    if !full.unwrap_or(false) {
        return Ok(Json(serde_json::json!(tags_data)));
    }

    let mut tag_names = tags_data.tags.clone().unwrap_or_default();
    tag_names.sort();

    let mut tag_results = Vec::new();
    for tag in tag_names {
        if let Ok(mut manifest) = client.get_manifest(&tags_data.name, &tag).await {
            manifest["name"] = Value::String(tag.clone());
            manifest["image_name"] = Value::String(name.clone());
            tag_results.push(manifest);
        }
    }

    Ok(Json(serde_json::json!({ "name": tags_data.name, "tags": tag_results })))
}

#[openapi()]
#[delete("/repos/<name>?<digest>")]
pub async fn delete_repo(_claims: Claims, token: RegistryToken, name: String, digest: String) -> Result<Json<bool>, Status> {
    let mut client = RegistryClient::new(token.0);
    client
        .delete_image(&name, &digest)
        .await
        .map(Json)
        .map_err(|_| Status::InternalServerError)
}