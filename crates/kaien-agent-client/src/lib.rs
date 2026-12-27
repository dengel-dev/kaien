use anyhow::{bail, Context, Result};
use kaien_config::types::{HealthResponse, ServerMetrics};
use kaien_state::app_fence::{AppFenceRequest, SignedAppFence};
use kaien_state::fleet::{AgentJob, AgentResult, FleetObservationRequest, SignedFleetObservation};
use reqwest::{Client, StatusCode};

pub enum AppFenceProbe {
    Observed(SignedAppFence),
    Unreachable,
}

// Restrict connection failures to transport errors. TLS and other handshake
// failures must remain errors, since they do not establish host unreachability.
fn unreachable_transport(error: &reqwest::Error) -> bool {
    if error.is_timeout() {
        return true;
    }
    if !error.is_connect() {
        return false;
    }
    let mut cause: &(dyn std::error::Error + 'static) = error;
    while let Some(next) = cause.source() {
        if let Some(io) = next.downcast_ref::<std::io::Error>() {
            return matches!(
                io.kind(),
                std::io::ErrorKind::ConnectionRefused
                    | std::io::ErrorKind::NetworkUnreachable
                    | std::io::ErrorKind::HostUnreachable
                    | std::io::ErrorKind::TimedOut
            );
        }
        cause = next;
    }
    false
}

#[derive(Clone)]
pub struct AgentClient {
    pub url: String,
    pub token: String,
    client: Client,
}

impl AgentClient {
    pub fn new(url: String, token: String) -> Result<Self> {
        let parsed = reqwest::Url::parse(&url).context("invalid agent URL")?;
        let host = parsed.host_str().context("agent URL has no hostname")?;
        if parsed.username() != ""
            || parsed.password().is_some()
            || !matches!(parsed.path(), "" | "/")
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            bail!("agent URL must be an origin without credentials, path, query, or fragment");
        }
        let loopback = host == "localhost"
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        if parsed.scheme() != "https" && !(parsed.scheme() == "http" && loopback) {
            bail!("remote agent URLs must use HTTPS; HTTP is allowed only on loopback");
        }

        let client = Self::build_client()?;

        Ok(Self {
            url: url.trim_end_matches('/').to_string(),
            token,
            client,
        })
    }

    /// Build the HTTP client, honouring optional private-CA and mTLS material.
    ///
    /// The agent may present a certificate from a private CA, and may require a
    /// client certificate in return. Both are opt-in via environment:
    ///
    ///   KAIEN_AGENT_CA           PEM bundle to trust in addition to the system store
    ///   KAIEN_AGENT_CLIENT_CERT  client certificate, PEM
    ///   KAIEN_AGENT_CLIENT_KEY   its private key, PKCS#8 PEM
    ///
    /// Certificate verification is never disabled — there is deliberately no
    /// "insecure" switch, because the thing being protected is a Docker socket.
    fn build_client() -> Result<Client> {
        let mut builder = Client::builder().redirect(reqwest::redirect::Policy::none());

        if let Ok(ca_path) = std::env::var("KAIEN_AGENT_CA") {
            let pem = std::fs::read(&ca_path)
                .with_context(|| format!("reading agent CA bundle {ca_path}"))?;
            let cert = reqwest::Certificate::from_pem(&pem)
                .with_context(|| format!("parsing agent CA bundle {ca_path}"))?;
            builder = builder.add_root_certificate(cert);
        }

        match (
            std::env::var("KAIEN_AGENT_CLIENT_CERT").ok(),
            std::env::var("KAIEN_AGENT_CLIENT_KEY").ok(),
        ) {
            (Some(cert_path), Some(key_path)) => {
                let cert = std::fs::read(&cert_path)
                    .with_context(|| format!("reading agent client certificate {cert_path}"))?;
                let key = std::fs::read(&key_path)
                    .with_context(|| format!("reading agent client key {key_path}"))?;
                // native-tls wants the certificate and a PKCS#8 key separately.
                let identity =
                    reqwest::Identity::from_pkcs8_pem(&cert, &key).with_context(|| {
                        format!("building a client identity from {cert_path} and {key_path}")
                    })?;
                builder = builder.identity(identity);
            }
            (None, None) => {}
            _ => bail!("KAIEN_AGENT_CLIENT_CERT and KAIEN_AGENT_CLIENT_KEY must be set together"),
        }

        builder.build().context("building the agent HTTP client")
    }

    async fn send_request<T: serde::de::DeserializeOwned>(
        &self,
        builder: reqwest::RequestBuilder,
    ) -> Result<T> {
        let res = builder
            .header("Authorization", format!("Bearer {}", self.token))
            .send()
            .await?;

        if !res.status().is_success() {
            let status = res.status();
            let text = res.text().await.unwrap_or_default();
            anyhow::bail!("Agent API error: {} - {}", status, text);
        }

        res.json::<T>().await.context("Failed to parse response")
    }

    pub async fn check_app_fence(&self, request: &AppFenceRequest) -> Result<AppFenceProbe> {
        let response = match self
            .client
            .post(format!("{}/app-fence", self.url))
            .bearer_auth(&self.token)
            .timeout(std::time::Duration::from_secs(7))
            .json(request)
            .send()
            .await
        {
            Ok(response) => response,
            Err(error) if unreachable_transport(&error) => return Ok(AppFenceProbe::Unreachable),
            Err(error) => return Err(error).context("App fence request failed"),
        };
        if !response.status().is_success() {
            bail!("App fence request failed: {}", response.status());
        }
        let observation = response
            .json()
            .await
            .context("Invalid app fence response")?;
        Ok(AppFenceProbe::Observed(observation))
    }

    pub async fn remote_job(
        &self,
        request: &kaien_state::remote_jobs::JobRequest,
    ) -> Result<kaien_state::remote_jobs::SignedJob> {
        let reply: kaien_state::remote_jobs::SignedJob = self
            .send_request(
                self.client
                    .post(format!("{}/jobs", self.url))
                    .timeout(std::time::Duration::from_secs(45))
                    .json(request),
            )
            .await?;

        Ok(reply)
    }

    pub async fn check_health(&self) -> Result<HealthResponse> {
        let url = format!("{}/health", self.url);
        self.send_request(
            self.client
                .get(&url)
                .timeout(std::time::Duration::from_secs(5)),
        )
        .await
    }

    /// Older agents do not implement signed observations. Only an explicit
    /// unsupported endpoint permits the controller to fall back to health.
    pub async fn observe(
        &self,
        request: &FleetObservationRequest,
    ) -> Result<Option<SignedFleetObservation>> {
        let response = self
            .client
            .post(format!("{}/observe", self.url))
            .bearer_auth(&self.token)
            .timeout(std::time::Duration::from_secs(8))
            .json(request)
            .send()
            .await?;
        if matches!(
            response.status(),
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
        ) {
            return Ok(None);
        }
        if !response.status().is_success() {
            bail!("Agent observation request failed: {}", response.status());
        }
        Ok(Some(
            response.json().await.context("Invalid agent observation")?,
        ))
    }

    pub async fn get_metrics(&self) -> Result<ServerMetrics> {
        let url = format!("{}/metrics", self.url);
        self.send_request(
            self.client
                .get(&url)
                .timeout(std::time::Duration::from_secs(5)),
        )
        .await
    }

    pub async fn deploy(&self, job: &AgentJob) -> Result<AgentResult> {
        let url = format!("{}/deploy", self.url);
        self.send_request(self.client.post(&url).json(job)).await
    }

    pub async fn stop_container(&self, container_id: &str) -> Result<()> {
        let url = format!("{}/stop", self.url);
        let payload = serde_json::json!({ "container_id": container_id });
        let res = self
            .client
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.token))
            .json(&payload)
            .send()
            .await?;

        if res.status().is_success() {
            Ok(())
        } else {
            let text = res.text().await.unwrap_or_default();
            anyhow::bail!("Failed to stop container: {}", text);
        }
    }

    pub async fn remove_container(&self, container_id: &str) -> Result<()> {
        let url = format!("{}/container/{}", self.url, container_id);
        let res = self
            .client
            .delete(&url)
            .header("Authorization", format!("Bearer {}", self.token))
            .send()
            .await?;

        if res.status().is_success() {
            Ok(())
        } else {
            let text = res.text().await.unwrap_or_default();
            anyhow::bail!("Failed to remove container: {}", text);
        }
    }

    /// For logs, since it's SSE, we return a response that can be streamed,
    /// or we can just fetch it as a raw stream to pipe through.
    /// In this case, we'll return a reqwest Response.
    pub async fn get_logs_stream(&self, container_id: &str) -> Result<reqwest::Response> {
        let url = format!("{}/logs/{}", self.url, container_id);
        let res = self
            .client
            .get(&url)
            .header("Authorization", format!("Bearer {}", self.token))
            .send()
            .await?;

        if res.status() == StatusCode::OK {
            Ok(res)
        } else {
            let text = res.text().await.unwrap_or_default();
            anyhow::bail!("Failed to get logs stream: {}", text);
        }
    }
}
