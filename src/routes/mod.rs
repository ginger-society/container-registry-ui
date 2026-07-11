// src/routes.rs
use ginger_shared_rs::rocket_utils::Claims;
use rocket::http::Status;
use rocket::serde::json::Json;
use rocket_okapi::openapi;
use serde_json::Value;

use crate::extractors::RegistryToken;
use crate::registry::RegistryClient;

use askama::Template;
use rocket::http::ContentType;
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

/// A sub-namespace visible at the current browse level, e.g. browsing "/"
/// and seeing a "ginger-society" folder because "ginger-society/frontend-app"
/// exists in the catalog.
pub struct NamespaceEntry {
    pub name: String, // just the segment, e.g. "ginger-society"
    pub path: String, // full path to link to, e.g. "ginger-society"
}

use rocket::form::Form;
use rocket::response::Redirect;

#[derive(rocket::FromForm)]
pub struct DeleteTagForm {
    pub repo: String,
    pub digest: String,
}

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

/// Splits the full catalog into what's visible directly under `prefix`:
/// - `namespaces`: distinct next path segments for repos nested deeper
///   than `prefix` (rendered as folders to click into)
/// - `repos`: full repo names that live directly under `prefix` (leaves)
///
/// `prefix` must have no leading/trailing slash; "" means top level.
/// Pure in-memory op — fine at the "hundreds of images" scale, avoids an
/// extra registry call per namespace segment.
fn browse_entries(names: &[String], prefix: &str) -> (Vec<String>, Vec<String>) {
    use std::collections::BTreeSet;

    let mut namespaces: BTreeSet<String> = BTreeSet::new();
    let mut repos: Vec<String> = Vec::new();

    for name in names {
        let rest = if prefix.is_empty() {
            name.as_str()
        } else if let Some(r) = name.strip_prefix(prefix).and_then(|r| r.strip_prefix('/')) {
            r
        } else {
            continue;
        };

        if rest.is_empty() {
            continue;
        }

        match rest.find('/') {
            Some(idx) => {
                namespaces.insert(rest[..idx].to_string());
            }
            None => repos.push(name.clone()),
        }
    }

    repos.sort();
    (namespaces.into_iter().collect(), repos)
}

/// This is the existing index.html template, extended with an optional
/// `prefix` and a `namespaces` list so the same page can render both the
/// root listing and a namespace-filtered listing. `repos` used to hold
/// every repo with its tags pre-fetched; it now holds only the repos that
/// are direct leaves under `prefix`, with tags left empty (no per-repo
/// tag calls for a listing page — see repo_name-less RepoListItem below).
#[derive(Template)]
#[template(path = "index.html")]
pub struct ReposIndexTemplate {
    pub prefix: Option<String>,
    pub namespaces: Vec<NamespaceEntry>,
    pub repos: Vec<String>,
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

#[derive(Template)]
#[template(path = "repo.html")]
pub struct RepoTemplate {
    pub repo_name: Option<String>,
    pub tags: Vec<TagView>,
}

impl<'r> Responder<'r, 'static> for RepoTemplate {
    fn respond_to(self, _req: &'r Request<'_>) -> response::Result<'static> {
        let html = self.render().map_err(|_| Status::InternalServerError)?;
        Response::build()
            .header(ContentType::HTML)
            .sized_body(html.len(), Cursor::new(html))
            .ok()
    }
}

/// Either a namespace/root listing or a single repo's tag/manifest detail
/// — decided in `repo_page` based on whether the path exactly matches a
/// catalog entry.
pub enum RepoPageResult {
    Browse(ReposIndexTemplate),
    Detail(RepoTemplate),
}

impl<'r> Responder<'r, 'static> for RepoPageResult {
    fn respond_to(self, req: &'r Request<'_>) -> response::Result<'static> {
        match self {
            RepoPageResult::Browse(t) => t.respond_to(req),
            RepoPageResult::Detail(t) => t.respond_to(req),
        }
    }
}

/// Mounted as a fixed path (not under the <repo_path..> wildcard) so it
/// can't collide with repo_page.
#[post("/delete", data = "<form>")]
pub async fn delete_tag(form: Form<DeleteTagForm>, token: RegistryToken, cookies: &rocket::http::CookieJar<'_>) -> PageOrRedirect<Redirect> {
    if let Err(redirect) = crate::auth::require_auth(cookies, &format!("/{}", form.repo)) {
        return PageOrRedirect::Redirect(redirect);
    }

    let mut client = RegistryClient::new(token.0);
    if let Err(e) = client.delete_image(&form.repo, &form.digest).await {
        eprintln!("delete_image failed for '{}' @ '{}': {:#}", form.repo, form.digest, e);
    }

    PageOrRedirect::Page(Redirect::to(format!("/{}", form.repo)))
}

#[get("/")]
pub async fn repos_index(token: RegistryToken, cookies: &rocket::http::CookieJar<'_>) -> PageOrRedirect<ReposIndexTemplate> {
    if let Err(redirect) = crate::auth::require_auth(cookies, "/") {
        return PageOrRedirect::Redirect(redirect);
    }

    let mut client = RegistryClient::new(token.0);
    let names = match client.get_images(300).await {
        Ok(c) => c.repositories.unwrap_or_default(),
        Err(e) => {
            eprintln!("get_images failed: {:#}", e);
            vec![]
        }
    };

    let (namespaces, repos) = browse_entries(&names, "");

    PageOrRedirect::Page(ReposIndexTemplate {
        prefix: None,
        namespaces: namespaces
            .into_iter()
            .map(|n| NamespaceEntry { path: n.clone(), name: n })
            .collect(),
        repos,
    })
}

fn format_size(bytes: u64) -> String {
    format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
}

/// Fetches tags + manifests for one exact repo name and builds the detail
/// view. Unchanged from before aside from the name.
async fn build_repo_detail(client: &mut RegistryClient, repo: &str) -> RepoTemplate {
    let tags_data = match client.get_image_tags(repo, 300).await {
        Ok(t) => t,
        Err(_) => return RepoTemplate { repo_name: Some(repo.to_string()), tags: vec![] },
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

    RepoTemplate { repo_name: Some(repo.to_string()), tags: views }
}

/// No Claims guard here deliberately — same as before.
///
/// Does double duty: if `repo_path` is an exact repo name, show the
/// tag/manifest detail page (old behavior). Otherwise treat it as a
/// namespace prefix and list what's under it via the same index template,
/// without fetching any tags.
#[get("/<repo_path..>", rank = 10)]
pub async fn repo_page(repo_path: PathBuf, token: RegistryToken, cookies: &rocket::http::CookieJar<'_>) -> PageOrRedirect<RepoPageResult> {
    let repo = repo_path.to_string_lossy().replace('\\', "/");
    let repo = repo.trim_end_matches('/').to_string();

    if let Err(redirect) = crate::auth::require_auth(cookies, &format!("/{}", repo)) {
        return PageOrRedirect::Redirect(redirect);
    }

    let mut client = RegistryClient::new(token.0);

    let names = match client.get_images(300).await {
        Ok(c) => c.repositories.unwrap_or_default(),
        Err(e) => {
            eprintln!("get_images failed: {:#}", e);
            vec![]
        }
    };

    if names.iter().any(|n| n == &repo) {
        let detail = build_repo_detail(&mut client, &repo).await;
        return PageOrRedirect::Page(RepoPageResult::Detail(detail));
    }

    let (namespaces, repos) = browse_entries(&names, &repo);

    PageOrRedirect::Page(RepoPageResult::Browse(ReposIndexTemplate {
        prefix: Some(repo.clone()),
        namespaces: namespaces
            .into_iter()
            .map(|n| NamespaceEntry { path: format!("{}/{}", repo, n), name: n })
            .collect(),
        repos,
    }))
}

#[openapi()]
#[get("/api/repos?<tags>")]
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
#[get("/api/repos/<name>?<full>")]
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
#[delete("/api/repos/<name>?<digest>")]
pub async fn delete_repo(_claims: Claims, token: RegistryToken, name: String, digest: String) -> Result<Json<bool>, Status> {
    let mut client = RegistryClient::new(token.0);
    client
        .delete_image(&name, &digest)
        .await
        .map(Json)
        .map_err(|_| Status::InternalServerError)
}