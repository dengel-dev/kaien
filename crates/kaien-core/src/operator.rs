use anyhow::{bail, Context, Result};
use reqwest::{Method, RequestBuilder, Response};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::time::Duration;
use uuid::Uuid;

#[derive(Clone)]
pub struct Operator {
    base: String,
    client: reqwest::Client,
}

impl Operator {
    pub fn connect() -> Result<Self> {
        Self::with_config(&crate::config::load_config()?)
    }

    pub fn with_config(config: &kaien_state::KaienConfig) -> Result<Self> {
        let mut token: reqwest::header::HeaderValue = config.cli_token.parse()?;
        token.set_sensitive(true);
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("X-Kaien-CLI-Token", token);
        Ok(Self {
            base: format!("http://localhost:{}/api", config.admin_port),
            client: reqwest::Client::builder()
                .default_headers(headers)
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(5))
                .build()?,
        })
    }

    pub fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.client.request(method, format!("{}{path}", self.base))
    }

    pub async fn send(request: RequestBuilder) -> Result<Response> {
        let response = request.send().await?;
        if !response.status().is_success() {
            let status = response.status();
            let text = response.text().await?;
            bail!("Kaien returned HTTP {status}: {text}");
        }
        Ok(response)
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        Ok(Self::send(
            self.request(Method::GET, path)
                .timeout(Duration::from_secs(10)),
        )
        .await?
        .json()
        .await?)
    }

    pub async fn post(&self, path: &str, body: Value) -> Result<Response> {
        // A synchronous stop waits for Docker's full ten-second grace period
        // and then removes the container before the API can acknowledge it.
        let timeout = if path.starts_with("/apps/") && path.ends_with("/stop") {
            Duration::from_secs(60)
        } else {
            Duration::from_secs(10)
        };
        Self::send(
            self.request(Method::POST, path)
                .json(&body)
                .timeout(timeout),
        )
        .await
    }

    pub async fn service(&self, name: &str, action: &str, arg: Option<&str>) -> Result<Value> {
        let id = self.find("/services", name).await?;
        let body = match (action, arg) {
            ("runtime", None) => return self.get(&format!("/services/{id}/runtime")).await,
            ("attach" | "detach", Some(app)) => json!({"app_id":self.find("/apps",app).await?}),
            ("restore", Some(backup)) => json!({"backup_id":Uuid::parse_str(backup)?}),
            ("upgrade", Some(version)) => json!({"version":version}),
            ("provision" | "health" | "backup" | "rotate" | "deprovision", None) => json!({}),
            _ => bail!("Invalid service action or arguments"),
        };
        let request = self
            .request(Method::POST, &format!("/services/{id}/{action}"))
            .json(&body)
            .timeout(Duration::from_secs(900));
        Ok(Self::send(request).await?.json().await?)
    }

    pub async fn sync_routing(&self, file: &std::path::Path) -> Result<String> {
        let routing = kaien_config::AppRoutingYaml::from_file(file)?;
        let path = format!("/apps/{}", self.find("/apps", &routing.name).await?);
        let volumes = kaien_config::AppVolumesYaml::from_file(file)?
            .volumes
            .map(|mounts| {
                mounts
                    .into_iter()
                    .map(|mount| {
                        kaien_state::models::VolumeMount::new(
                            mount.host_path,
                            mount.container_path,
                            mount.read_only,
                        )
                    })
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?;
        Operator::send(
            self.request(Method::PATCH, &format!("{path}/routing"))
                .json(&json!({
                    "domain": routing.route_string()?,
                    "port": routing.port,
                    "health_check_path": routing.health_check_path,
                    "auto_deploy": routing.auto_deploy,
                })),
        )
        .await?;
        if let Some(volumes) = volumes {
            Operator::send(
                self.request(Method::PATCH, &format!("{path}/volumes"))
                    .json(&json!({ "volumes": volumes })),
            )
            .await?;
        }
        Ok(routing.name)
    }

    pub async fn delete_env(&self, app_path: &str, key: &str) -> Result<()> {
        let mut url = reqwest::Url::parse(&format!("{}{app_path}/env", self.base))?;
        url.path_segments_mut()
            .map_err(|_| anyhow::anyhow!("Invalid API base URL"))?
            .push(key);
        Self::send(self.client.delete(url)).await?;
        Ok(())
    }

    pub async fn remove(&self, collection: &str, name: &str) -> Result<()> {
        let id = self.find(collection, name).await?;
        Self::send(self.request(Method::DELETE, &format!("{collection}/{id}"))).await?;
        Ok(())
    }

    pub async fn server(&self, name: &str, suffix: &str) -> Result<Value> {
        let id = self.find("/servers", name).await?;
        self.get(&format!("/servers/{id}{suffix}")).await
    }

    pub async fn ping(&self, name: &str) -> Result<Value> {
        let id = self.find("/servers", name).await?;
        Ok(self
            .post(&format!("/servers/{id}/ping"), json!({}))
            .await?
            .json()
            .await?)
    }

    pub async fn add_server(&self, name: &str, url: &str, token: &str) -> Result<Value> {
        Ok(self
            .post(
                "/servers",
                json!({"name": name, "agent_url": url, "agent_token": token}),
            )
            .await?
            .json()
            .await?)
    }

    pub async fn find(&self, collection: &str, name: &str) -> Result<Uuid> {
        let records: Vec<Value> = self.get(collection).await?;
        let id = records
            .iter()
            .find(|record| record["name"].as_str() == Some(name))
            .and_then(|record| record["id"].as_str())
            .with_context(|| format!("{name} was not found in {collection}"))?;
        Ok(Uuid::parse_str(id)?)
    }
}

/// Parse complete SSE events across arbitrary HTTP chunk boundaries.
pub async fn next_log(response: &mut Response, pending: &mut Vec<u8>) -> Result<Option<String>> {
    loop {
        if let Some(end) = pending.windows(2).position(|bytes| bytes == b"\n\n") {
            let event: Vec<_> = pending.drain(..end + 2).collect();
            let event = String::from_utf8_lossy(&event);
            let lines: Vec<_> = event
                .lines()
                .filter_map(|line| line.strip_prefix("data: "))
                .collect();
            if !lines.is_empty() {
                return Ok(Some(lines.join("\n")));
            }
            continue;
        }
        let Some(chunk) = response.chunk().await? else {
            return Ok(None);
        };
        pending.extend_from_slice(&chunk);
        anyhow::ensure!(pending.len() <= 4 * 1024 * 1024, "Log event exceeds 4 MiB");
    }
}

pub fn service_request(name: &str, template: &str) -> Result<Value> {
    let (kind, version) = template.split_once(':').unwrap_or((template, "latest"));
    let kind = match kind.to_ascii_lowercase().as_str() {
        "postgres" => "Postgres",
        "valkey" => "Valkey",
        "redis" => "Redis",
        "surrealdb" => "SurrealDB",
        "minio" => "Minio",
        _ => bail!(
            "Expected postgres, valkey, redis, surrealdb or minio, optionally followed by :version"
        ),
    };
    anyhow::ensure!(
        !name.trim().is_empty() && !version.trim().is_empty(),
        "Missing service name or version"
    );
    Ok(json!({"name": name, "template": {"type": kind, "version": version}}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registration_uses_api_template_names_and_versions() {
        for kind in ["Postgres", "Valkey", "Redis", "SurrealDB", "Minio"] {
            let request = service_request("db", &format!("{kind}:17")).unwrap();
            let template: kaien_state::models::ServiceTemplate =
                serde_json::from_value(request["template"].clone()).unwrap();
            assert_eq!(template.image_tag().1, "17");
        }
        assert!(service_request("db", "other").is_err());
        assert!(service_request("db", "redis:").is_err());
    }
}
