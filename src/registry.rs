// src/registry.rs
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::env;

pub struct RegistryClient {
    base_url: String,
    domain: String,
    auth_server: String,
    password: String,
    client: Client,
    token_cache: std::collections::HashMap<String, String>,
}

#[derive(Deserialize)]
struct TokenResponse {
    token: String,
}

#[derive(Deserialize, Serialize, Debug, Clone, Default)]
pub struct CatalogResponse {
    pub repositories: Option<Vec<String>>,
}

#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct TagsListResponse {
    pub name: String,
    pub tags: Option<Vec<String>>,
}

impl RegistryClient {
    pub fn new(password: String) -> Self {
        let host = env::var("REGISTRY_HOST").expect("REGISTRY_HOST must be set");
        let ssl = env::var("REGISTRY_SSL")
            .map(|v| v.to_lowercase() == "true" || v == "1")
            .unwrap_or(false);
        let auth_server = env::var("AUTH_SERVER")
            .unwrap_or_else(|_| "http://host.docker.internal:8000/token".to_string());

        Self {
            base_url: format!("http{}://{}/v2/", if ssl { "s" } else { "" }, host),
            domain: host,
            auth_server,
            password,
            client: Client::new(),
            token_cache: std::collections::HashMap::new(),
        }
    }

    /// Fetches (and caches for the lifetime of this client instance) a
    /// scoped bearer token, using the caller's token as the basic-auth
    /// password — same exchange as _fetchToken() in the JS version.
    async fn get_token(&mut self, scope: &str) -> anyhow::Result<String> {
        if let Some(t) = self.token_cache.get(scope) {
            return Ok(t.clone());
        }

        let resp = self
            .client
            .get(&self.auth_server)
            .query(&[
                ("service", self.domain.as_str()),
                ("scope", scope),
                ("account", "__token__"),
            ])
            .basic_auth("__token__", Some(&self.password))
            .send()
            .await?;

        let status = resp.status();
        let body = resp.text().await?;

        if !status.is_success() {
            anyhow::bail!("auth server returned {} for scope '{}': {}", status, scope, body);
        }

        let parsed: TokenResponse = serde_json::from_str(&body)
            .map_err(|e| anyhow::anyhow!("failed to parse token response: {} — body was: {}", e, body))?;

        self.token_cache.insert(scope.to_string(), parsed.token.clone());
        Ok(parsed.token)
    }

    pub async fn get_images(&mut self, limit: u32) -> anyhow::Result<CatalogResponse> {
        let token = self.get_token("registry:catalog:*").await?;
        let resp = self
            .client
            .get(format!("{}_catalog?n={}", self.base_url, limit))
            .bearer_auth(&token)
            .send()
            .await?;

        let status = resp.status();
        let body = resp.text().await?;

        eprintln!("get_images: status={} body={:?}", status, body);

        if !status.is_success() {
            anyhow::bail!("registry catalog request returned {}: {}", status, body);
        }

        serde_json::from_str(&body)
            .map_err(|e| anyhow::anyhow!("failed to parse catalog response: {} — body was: {}", e, body))
    }

    pub async fn get_image_tags(&mut self, image: &str, limit: u32) -> anyhow::Result<TagsListResponse> {
        let scope = format!("repository:{}:pull", image);
        let token = self.get_token(&scope).await?;
        let resp = self
            .client
            .get(format!("{}{}/tags/list?n={}", self.base_url, image, limit))
            .bearer_auth(token)
            .send()
            .await?;

        let status = resp.status();
        let body = resp.text().await?;

        if !status.is_success() {
            anyhow::bail!("registry returned {} for '{}': {}", status, image, body);
        }

        serde_json::from_str(&body)
            .map_err(|e| anyhow::anyhow!("failed to parse tags response for '{}': {} — body was: {}", image, e, body))
    }

    /// Fetches a manifest; for OCI manifests, also pulls the config blob
    /// to populate architecture/os/variant/created (same as the OCI branch
    /// in getManifest()). The Docker v2 "fetch v1 manifest for history"
    /// branch from the JS version is intentionally left out here — say the
    /// word if you still need that legacy path ported too.
    pub async fn get_manifest(&mut self, image: &str, reference: &str) -> anyhow::Result<Value> {
        let scope = format!("repository:{}:pull", image);
        let token = self.get_token(&scope).await?;

        let resp = self
            .client
            .get(format!("{}{}/manifests/{}", self.base_url, image, reference))
            .bearer_auth(&token)
            .header(
                "Accept",
                "application/vnd.docker.distribution.manifest.v2+json, \
                 application/vnd.docker.distribution.manifest.list.v2+json, \
                 application/vnd.oci.image.manifest.v1+json, \
                 application/vnd.oci.image.index.v1+json, */*",
            )
            .send()
            .await?;

        let digest = resp
            .headers()
            .get("docker-content-digest")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);

        let mut manifest: Value = resp.json().await?;
        if let Some(d) = digest {
            manifest["digest"] = Value::String(d);
        }

        let is_oci = manifest["mediaType"]
            .as_str()
            .map(|s| s.contains("oci"))
            .unwrap_or(false);

        if is_oci {
            if let Some(config_digest) = manifest.pointer("/config/digest").and_then(|v| v.as_str()) {
                let config_digest = config_digest.to_string();
                if let Ok(config_resp) = self
                    .client
                    .get(format!("{}{}/blobs/{}", self.base_url, image, config_digest))
                    .bearer_auth(&token)
                    .send()
                    .await
                {
                    if let Ok(config) = config_resp.json::<Value>().await {
                        manifest["info"] = serde_json::json!({
                            "architecture": config.get("architecture"),
                            "os": config.get("os"),
                            "variant": config.get("variant"),
                            "created": config.get("created"),
                        });
                    }
                }
            }
        }

        Ok(manifest)
    }

    pub async fn delete_image(&mut self, image: &str, digest: &str) -> anyhow::Result<bool> {
        let scope = format!("repository:{}:push,pull,delete", image);
        let token = self.get_token(&scope).await?;
        let resp = self
            .client
            .delete(format!("{}{}/manifests/{}", self.base_url, image, digest))
            .bearer_auth(token)
            .send()
            .await?;
        match resp.status().as_u16() {
            202 => Ok(true),
            404 => Ok(false),
            s => anyhow::bail!("registry delete failed: HTTP {}", s),
        }
    }
}