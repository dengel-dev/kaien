//! Opt-in experiment with Cloudflare's dedicated Worker Previews API.
//! The only uploaded code is the reviewed, stateless example shipped with Kaien.
use crate::state::AppState;
use axum::{extract::State, http::StatusCode, Json};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use kaien_state::models::CloudflarePreviewConfig;
use reqwest::{Client, Method};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, time::Duration};

const API: &str = "https://api.cloudflare.com/client/v4";
const FIXTURES: [(&str, &str); 2] = [
    (
        "v1",
        include_str!("../../../../examples/providers/cloudflare/worker-v1.mjs"),
    ),
    (
        "v2",
        include_str!("../../../../examples/providers/cloudflare/worker-v2.mjs"),
    ),
];

type ApiError = (StatusCode, Json<Value>);
type Result<T> = std::result::Result<T, ApiError>;

fn error(status: StatusCode, message: impl Into<String>) -> ApiError {
    (status, Json(json!({"error": message.into()})))
}

fn provider_error(message: impl Into<String>) -> ApiError {
    error(StatusCode::BAD_GATEWAY, message)
}

fn hex_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn slug(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 63
        && !value.starts_with('-')
        && !value.ends_with('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn owner(cfg: &CloudflarePreviewConfig) -> String {
    format!("kaien-owner-{}", cfg.owner_tag)
}

fn digest(source: &str) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(source.as_bytes())))
}

fn config_valid(cfg: &CloudflarePreviewConfig) -> bool {
    hex_id(&cfg.account_id)
        && hex_id(&cfg.worker_id)
        && hex_id(&cfg.owner_tag)
        && slug(&cfg.account_subdomain)
        && slug(&cfg.preview_name)
        && cfg.preview_name.starts_with("kaien-")
        && cfg.preview_name.len() <= 32
}

#[derive(Deserialize)]
struct Envelope {
    success: bool,
    #[serde(default)]
    result: Value,
    #[serde(default)]
    errors: Option<Vec<ProviderCode>>,
}

#[derive(Deserialize)]
struct ProviderCode {
    code: u64,
}

#[derive(Deserialize)]
struct Worker {
    id: String,
    name: String,
    #[serde(default)]
    subdomain: WorkerSubdomain,
}

#[derive(Default, Deserialize)]
struct WorkerSubdomain {
    #[serde(default)]
    previews_enabled: bool,
}

#[derive(Deserialize)]
struct Preview {
    id: String,
    name: String,
    slug: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    urls: Vec<String>,
}

#[derive(Deserialize)]
struct Deployment {
    id: String,
    #[serde(default)]
    annotations: BTreeMap<String, String>,
    #[serde(default)]
    modules: Vec<Module>,
}

#[derive(Deserialize)]
struct Module {
    name: String,
    content_type: String,
    content_base64: String,
}

impl Deployment {
    fn tag(&self) -> Option<&str> {
        self.annotations.get("workers/tag").map(String::as_str)
    }

    fn verified_digest(&self) -> Option<&str> {
        let [module] = self.modules.as_slice() else {
            return None;
        };
        if module.name != "worker.mjs" || module.content_type != "application/javascript+module" {
            return None;
        }
        let source = STANDARD.decode(&module.content_base64).ok()?;
        let (_, expected) = FIXTURES
            .iter()
            .find(|(_, fixture)| fixture.as_bytes() == source.as_slice())?;
        let tag = self.tag()?;
        (digest(expected) == tag).then_some(tag)
    }
}

struct Remote<'a> {
    cfg: &'a CloudflarePreviewConfig,
    http: Client,
    root: String,
    token: String,
}

impl<'a> Remote<'a> {
    fn new(cfg: &'a CloudflarePreviewConfig) -> Result<Self> {
        if !config_valid(cfg) {
            return Err(error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Invalid Cloudflare preview operator configuration",
            ));
        }
        let token = kaien_build::private_input(&cfg.token_file).map_err(|_| {
            error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Cloudflare preview token must be a private regular file",
            )
        })?;
        Self::at(cfg, API, token)
    }

    fn at(cfg: &'a CloudflarePreviewConfig, api: &str, token: String) -> Result<Self> {
        let http = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|_| provider_error("Could not initialize Cloudflare API client"))?;
        Ok(Self {
            cfg,
            http,
            token,
            root: format!(
                "{api}/accounts/{}/workers/workers/{}",
                cfg.account_id, cfg.worker_id
            ),
        })
    }

    async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        missing: bool,
    ) -> Result<Option<T>> {
        let mut request = self
            .http
            .request(method, format!("{}{path}", self.root))
            .bearer_auth(&self.token);
        if let Some(value) = body {
            request = request.json(&value);
        }
        let mut response = request
            .send()
            .await
            .map_err(|_| provider_error("Cloudflare request failed; refresh before retrying"))?;
        let status = response.status();
        if missing && status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| {
            provider_error("Cloudflare response interrupted; refresh before retrying")
        })? {
            if bytes.len() + chunk.len() > 1024 * 1024 {
                return Err(provider_error("Cloudflare returned an oversized response"));
            }
            bytes.extend_from_slice(&chunk);
        }
        // Provider messages can contain source or credentials. Only pass on
        // the HTTP status and numeric error codes, never the raw response.
        let envelope: Envelope = serde_json::from_slice(&bytes).map_err(|_| {
            provider_error(format!(
                "Cloudflare HTTP {}: invalid API response",
                status.as_u16()
            ))
        })?;
        if !status.is_success() || !envelope.success {
            let codes = envelope
                .errors
                .as_deref()
                .unwrap_or_default()
                .iter()
                .take(6)
                .map(|e| e.code.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(provider_error(format!("Cloudflare HTTP {} (error codes: {codes}); check the Worker, token permissions and preview availability", status.as_u16())));
        }
        serde_json::from_value(envelope.result)
            .map(Some)
            .map_err(|_| provider_error("Cloudflare returned an unexpected result"))
    }

    async fn required<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<T> {
        self.call(method, path, body, false)
            .await?
            .ok_or_else(|| provider_error("Cloudflare returned no result"))
    }

    async fn worker(&self) -> Result<Worker> {
        let worker: Worker = self.required(Method::GET, "", None).await?;
        if worker.id != self.cfg.worker_id
            || !slug(&worker.name)
            || self.cfg.preview_name.len() + 1 + worker.name.len() > 63
        {
            return Err(provider_error(
                "Unexpected Worker identity or preview hostname",
            ));
        }
        Ok(worker)
    }

    fn owned(&self, preview: Preview) -> Result<Preview> {
        if !hex_id(&preview.id)
            || preview.name != self.cfg.preview_name
            || preview.slug != self.cfg.preview_name
            || !preview.tags.contains(&owner(self.cfg))
        {
            return Err(error(StatusCode::CONFLICT, "The configured Preview is not owned by this experiment. Review its name and owner tag in Cloudflare."));
        }
        Ok(preview)
    }

    async fn preview(&self) -> Result<Option<Preview>> {
        let result = self
            .call(
                Method::GET,
                &format!("/previews/{}", self.cfg.preview_name),
                None,
                true,
            )
            .await?;
        result.map(|preview| self.owned(preview)).transpose()
    }

    async fn latest(&self, preview: &Preview) -> Result<Option<Deployment>> {
        let result: Option<Deployment> = self
            .call(
                Method::GET,
                &format!(
                    "/previews/{}/deployments/latest?include=modules",
                    preview.id
                ),
                None,
                true,
            )
            .await?;
        if result
            .as_ref()
            .is_some_and(|d| uuid::Uuid::parse_str(&d.id).is_err())
        {
            return Err(provider_error(
                "Cloudflare returned an invalid Preview deployment identity",
            ));
        }
        Ok(result)
    }

    async fn current(&self) -> Result<(Worker, Option<Preview>, Option<Deployment>)> {
        let worker = self.worker().await?;
        let preview = self.preview().await?;
        let deployment = match &preview {
            Some(p) => self.latest(p).await?,
            None => None,
        };
        Ok((worker, preview, deployment))
    }

    fn view(
        &self,
        worker: &Worker,
        preview: Option<&Preview>,
        deployment: Option<&Deployment>,
    ) -> Value {
        let expected_url = format!(
            "https://{}-{}.{}.workers.dev",
            self.cfg.preview_name, worker.name, self.cfg.account_subdomain
        );
        let url = preview
            .filter(|p| {
                worker.subdomain.previews_enabled
                    && deployment.and_then(Deployment::verified_digest).is_some()
                    && p.urls
                        .iter()
                        .any(|u| u.trim_end_matches('/') == expected_url)
            })
            .map(|_| expected_url);
        json!({
            "configured":true,"worker":worker.name,"preview_name":self.cfg.preview_name,
            "preview_urls_enabled":worker.subdomain.previews_enabled,"preview_id":preview.map(|p| &p.id),"deployment_id":deployment.map(|d| &d.id),
            "deployed_sha256":deployment.and_then(Deployment::verified_digest),
            "url":url,"fixtures":FIXTURES.map(|(name,source)|json!({"name":name,"sha256":digest(source)}))
        })
    }

    async fn start(&self, req: DeployRequest) -> Result<Value> {
        let source = req.reviewed_source()?;
        let (worker, existing, latest) = self.current().await?;
        if !worker.subdomain.previews_enabled {
            return Err(error(
                StatusCode::CONFLICT,
                "Enable Preview URLs on the dedicated test Worker in Cloudflare, then refresh.",
            ));
        }
        // A lost response can be reconciled by the provider's recorded tag
        // and the exact code retrieved for the latest deployment.
        if latest.as_ref().and_then(Deployment::verified_digest)
            == Some(req.expected_sha256.as_str())
        {
            return Ok(self.view(&worker, existing.as_ref(), latest.as_ref()));
        }
        if existing.as_ref().map(|p| &p.id) != req.expected_preview_id.as_ref()
            || latest.as_ref().map(|d| &d.id) != req.expected_deployment_id.as_ref()
        {
            return Err(error(
                StatusCode::CONFLICT,
                "The Cloudflare Preview changed. Refresh and review again.",
            ));
        }
        let preview = match existing {
            Some(p) => p,
            None => self.owned(
                self.required(
                    Method::POST,
                    "/previews?ignore_base_config=true",
                    Some(json!({
                        "name":self.cfg.preview_name,"tags":[owner(self.cfg)],"logpush":false,
                        "observability":{"enabled":false},"tail_consumers":[]
                    })),
                )
                .await?,
            )?,
        };
        let deployment: Deployment = self.required(Method::POST, &format!("/previews/{}/deployments", preview.id), Some(json!({
            "compatibility_date":"2025-08-06","main_module":"worker.mjs","bindings":[],
            "modules":[{"name":"worker.mjs","content_type":"application/javascript+module","content_base64":STANDARD.encode(source)}],
            "annotations":{"workers/tag":req.expected_sha256,"workers/message":"Kaien stateless preview experiment"}
        }))).await?;
        if uuid::Uuid::parse_str(&deployment.id).is_err()
            || deployment.tag() != Some(req.expected_sha256.as_str())
        {
            return Err(provider_error(
                "Cloudflare response did not confirm the reviewed deployment; refresh its status",
            ));
        }
        let observed = self
            .preview()
            .await?
            .filter(|p| p.id == preview.id)
            .ok_or_else(|| {
                provider_error("Cloudflare Preview identity changed; refresh its status")
            })?;
        let verified = self
            .latest(&observed)
            .await?
            .filter(|d| {
                d.id == deployment.id && d.verified_digest() == Some(req.expected_sha256.as_str())
            })
            .ok_or_else(|| {
                provider_error(
                    "Cloudflare has not confirmed the exact deployed module; refresh its status",
                )
            })?;
        Ok(self.view(&worker, Some(&observed), Some(&verified)))
    }

    async fn remove(&self, req: RemoveRequest) -> Result<Value> {
        if !req.confirm {
            return Err(error(
                StatusCode::BAD_REQUEST,
                "Confirm removal of this exact Cloudflare Preview",
            ));
        }
        let worker = self.worker().await?;
        let preview = self.preview().await?;
        if let Some(preview) = preview {
            if preview.id != req.expected_preview_id {
                return Err(error(
                    StatusCode::CONFLICT,
                    "The Cloudflare Preview changed. Refresh before removing it.",
                ));
            }
            let _: Value = self
                .required(Method::DELETE, &format!("/previews/{}", preview.id), None)
                .await?;
            if self.preview().await?.is_some() {
                return Err(provider_error(
                    "Cloudflare has not confirmed Preview removal; refresh its status",
                ));
            }
        }
        Ok(self.view(&worker, None, None))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeployRequest {
    variant: String,
    expected_sha256: String,
    expected_preview_id: Option<String>,
    expected_deployment_id: Option<String>,
    confirm: bool,
}

impl DeployRequest {
    fn reviewed_source(&self) -> Result<&'static str> {
        let source = FIXTURES
            .iter()
            .find(|(name, _)| *name == self.variant)
            .map(|(_, source)| *source)
            .ok_or_else(|| {
                error(
                    StatusCode::BAD_REQUEST,
                    "Select a shipped stateless Worker fixture",
                )
            })?;
        if !self.confirm || self.expected_sha256 != digest(source) {
            return Err(error(
                StatusCode::BAD_REQUEST,
                "Review and confirm the exact Worker fixture before deployment",
            ));
        }
        Ok(source)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveRequest {
    expected_preview_id: String,
    confirm: bool,
}

pub async fn status(State(state): State<AppState>) -> Result<Json<Value>> {
    let Some(cfg) = &state.config.cloudflare_preview else {
        return Ok(Json(json!({"configured":false})));
    };
    let _guard = state.cloudflare_preview_lock.lock().await;
    let remote = Remote::new(cfg)?;
    let (worker, preview, deployment) = remote.current().await?;
    Ok(Json(remote.view(
        &worker,
        preview.as_ref(),
        deployment.as_ref(),
    )))
}

pub async fn deploy(
    State(state): State<AppState>,
    Json(req): Json<DeployRequest>,
) -> Result<Json<Value>> {
    let cfg = state.config.cloudflare_preview.as_ref().ok_or_else(|| {
        error(
            StatusCode::NOT_FOUND,
            "Cloudflare Preview experiment is disabled",
        )
    })?;
    req.reviewed_source()?;
    let _guard = state.cloudflare_preview_lock.lock().await;
    Remote::new(cfg)?.start(req).await.map(Json)
}

pub async fn remove(
    State(state): State<AppState>,
    Json(req): Json<RemoveRequest>,
) -> Result<Json<Value>> {
    let cfg = state.config.cloudflare_preview.as_ref().ok_or_else(|| {
        error(
            StatusCode::NOT_FOUND,
            "Cloudflare Preview experiment is disabled",
        )
    })?;
    let _guard = state.cloudflare_preview_lock.lock().await;
    Remote::new(cfg)?.remove(req).await.map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, extract::Request, response::IntoResponse, Router};
    use std::{path::PathBuf, sync::Arc};
    use tokio::{net::TcpListener, sync::Mutex};

    const ACCOUNT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const WORKER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const PREVIEW: &str = "cccccccccccccccccccccccccccccccc";
    const URL: &str = "https://kaien-demo-test-worker.example.workers.dev";

    fn config() -> CloudflarePreviewConfig {
        CloudflarePreviewConfig {
            account_id: ACCOUNT.into(),
            worker_id: WORKER.into(),
            account_subdomain: "example".into(),
            preview_name: "kaien-demo".into(),
            owner_tag: "dddddddddddddddddddddddddddddddd".into(),
            token_file: PathBuf::from("/unused/credential"),
        }
    }

    fn request(variant: &str, preview: Option<&str>, deployment: Option<&str>) -> DeployRequest {
        let (_, source) = FIXTURES.iter().find(|(name, _)| *name == variant).unwrap();
        DeployRequest {
            variant: variant.into(),
            expected_sha256: digest(source),
            expected_preview_id: preview.map(str::to_owned),
            expected_deployment_id: deployment.map(str::to_owned),
            confirm: true,
        }
    }

    #[derive(Default)]
    struct MockProvider {
        preview: Option<Value>,
        deployment: Option<Value>,
        mutations: Vec<String>,
        fail: bool,
        preview_urls_disabled: bool,
    }

    fn success(value: Value) -> impl IntoResponse {
        Json(json!({"success":true,"result":value,"errors":[]}))
    }

    fn missing() -> impl IntoResponse {
        (
            StatusCode::NOT_FOUND,
            Json(json!({"success":false,"result":null,"errors":[{"code":7003}]})),
        )
    }

    async fn mock(
        State(provider): State<Arc<Mutex<MockProvider>>>,
        req: Request<Body>,
    ) -> axum::response::Response {
        let method = req.method().clone();
        let root = format!("/accounts/{ACCOUNT}/workers/workers/{WORKER}");
        let path = req
            .uri()
            .path()
            .strip_prefix(&root)
            .expect("fixed account and Worker")
            .to_owned();
        let query = req.uri().query().map(str::to_owned);
        assert_eq!(req.headers()["authorization"], "Bearer fixture-credential");
        let body = axum::body::to_bytes(req.into_body(), 32 * 1024)
            .await
            .unwrap();
        let mut provider = provider.lock().await;
        if provider.fail {
            return (StatusCode::FORBIDDEN, Json(json!({"success":false,"errors":[{"code":10000,"message":"fixture-credential PRIVATE SOURCE"}]}))).into_response();
        }
        match (method.clone(), path.as_str()) {
            (Method::GET, "") => success(json!({"id":WORKER,"name":"test-worker","subdomain":{"previews_enabled":!provider.preview_urls_disabled}})).into_response(),
            (Method::GET, "/previews/kaien-demo") => match &provider.preview {
                Some(p) => success(p.clone()).into_response(),
                None => missing().into_response(),
            },
            (Method::POST, "/previews") => {
                assert_eq!(query.as_deref(), Some("ignore_base_config=true"));
                assert!(provider.preview.is_none());
                let payload: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(payload["name"], "kaien-demo");
                assert_eq!(payload["tags"], json!([owner(&config())]));
                assert_eq!(payload["tail_consumers"], json!([]));
                assert_eq!(payload["logpush"], false);
                let p = json!({"id":PREVIEW,"name":"kaien-demo","slug":"kaien-demo","tags":[owner(&config())],"urls":[URL,"https://unrelated.example.org/"]});
                provider.preview = Some(p.clone());
                provider.mutations.push("create preview".into());
                success(p).into_response()
            }
            (Method::GET, p) if p == format!("/previews/{PREVIEW}/deployments/latest") => {
                assert_eq!(query.as_deref(), Some("include=modules"));
                match &provider.deployment {
                    Some(d) => success(d.clone()).into_response(),
                    None => missing().into_response(),
                }
            }
            (Method::POST, p) if p == format!("/previews/{PREVIEW}/deployments") => {
                let payload: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(payload["bindings"], json!([]));
                assert_eq!(payload["main_module"], "worker.mjs");
                assert_eq!(payload["modules"].as_array().unwrap().len(), 1);
                let content = STANDARD
                    .decode(payload["modules"][0]["content_base64"].as_str().unwrap())
                    .unwrap();
                let source = String::from_utf8(content).unwrap();
                assert!(FIXTURES.iter().any(|(_, fixture)| *fixture == source));
                assert_eq!(payload["annotations"]["workers/tag"], digest(&source));
                let d = json!({"id":uuid::Uuid::new_v4().to_string(),"annotations":payload["annotations"],"modules":payload["modules"]});
                provider.deployment = Some(d.clone());
                provider.mutations.push("deploy preview".into());
                // The live API can report null error/message arrays and omit
                // module content from the initial deployment response.
                let mut initial = d;
                initial.as_object_mut().unwrap().remove("modules");
                Json(json!({"success":true,"result":initial,"errors":null,"messages":null}))
                    .into_response()
            }
            (Method::DELETE, p) if p == format!("/previews/{PREVIEW}") => {
                assert!(query.is_none(), "never force deletion");
                provider.preview = None;
                provider.deployment = None;
                provider.mutations.push("delete preview".into());
                success(Value::Null).into_response()
            }
            _ => panic!("unexpected API call {method} {path}"),
        }
    }

    async fn server(provider: Arc<Mutex<MockProvider>>) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            axum::serve(listener, Router::new().fallback(mock).with_state(provider))
                .await
                .unwrap();
        });
        (address, task)
    }

    #[tokio::test]
    async fn create_update_retry_and_remove_are_preview_only() {
        let provider = Arc::new(Mutex::new(MockProvider::default()));
        let (api, task) = server(provider.clone()).await;
        let cfg = config();
        let remote = Remote::at(&cfg, &api, "fixture-credential".into()).unwrap();
        let first = remote.start(request("v1", None, None)).await.unwrap();
        assert_eq!(first["url"], URL);
        assert_eq!(first["preview_id"], PREVIEW);
        let one = first["deployment_id"].as_str().unwrap();
        let replay = remote.start(request("v1", None, None)).await.unwrap();
        assert_eq!(replay["deployment_id"], one);
        assert_eq!(
            remote.start(request("v2", None, None)).await.unwrap_err().0,
            StatusCode::CONFLICT
        );
        let second = remote
            .start(request("v2", Some(PREVIEW), Some(one)))
            .await
            .unwrap();
        assert_ne!(second["deployment_id"], one);
        // A provider tag alone is not evidence that the expected bytes serve.
        provider.lock().await.deployment.as_mut().unwrap()["modules"][0]["content_base64"] =
            json!(STANDARD.encode(FIXTURES[0].1));
        let (worker, preview, deployment) = remote.current().await.unwrap();
        let changed = remote.view(&worker, preview.as_ref(), deployment.as_ref());
        assert!(changed["deployed_sha256"].is_null());
        assert!(changed["url"].is_null());
        assert_eq!(
            remote
                .remove(RemoveRequest {
                    expected_preview_id: "wrong".into(),
                    confirm: true
                })
                .await
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );
        let removed = remote
            .remove(RemoveRequest {
                expected_preview_id: PREVIEW.into(),
                confirm: true,
            })
            .await
            .unwrap();
        assert!(removed["preview_id"].is_null());
        assert_eq!(
            provider.lock().await.mutations,
            [
                "create preview",
                "deploy preview",
                "deploy preview",
                "delete preview"
            ]
        );
        task.abort();
    }

    #[tokio::test]
    async fn unowned_previews_and_bad_reviews_are_refused_and_errors_are_redacted() {
        let p = MockProvider {
            preview: Some(
                json!({"id":PREVIEW,"name":"kaien-demo","slug":"kaien-demo","tags":["foreign"],"urls":[]}),
            ),
            ..Default::default()
        };
        let provider = Arc::new(Mutex::new(p));
        let (api, task) = server(provider.clone()).await;
        let cfg = config();
        let remote = Remote::at(&cfg, &api, "fixture-credential".into()).unwrap();
        assert_eq!(
            remote
                .start(request("v2", Some(PREVIEW), None))
                .await
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            remote
                .remove(RemoveRequest {
                    expected_preview_id: PREVIEW.into(),
                    confirm: true
                })
                .await
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );
        let mut wrong = request("v1", None, None);
        wrong.expected_sha256 = "wrong".into();
        assert_eq!(
            remote.start(wrong).await.unwrap_err().0,
            StatusCode::BAD_REQUEST
        );
        provider.lock().await.fail = true;
        let failure = remote.start(request("v1", None, None)).await.unwrap_err();
        let message = failure.1 .0.to_string();
        assert!(message.contains("10000"));
        assert!(!message.contains("fixture-credential"));
        assert!(!message.contains("PRIVATE SOURCE"));
        assert!(provider.lock().await.mutations.is_empty());
        task.abort();
    }

    #[tokio::test]
    async fn disabled_provider_preview_urls_refuse_deployment() {
        let provider = Arc::new(Mutex::new(MockProvider {
            preview_urls_disabled: true,
            ..Default::default()
        }));
        let (api, task) = server(provider.clone()).await;
        let cfg = config();
        let remote = Remote::at(&cfg, &api, "fixture-credential".into()).unwrap();
        let (worker, preview, deployment) = remote.current().await.unwrap();
        assert_eq!(
            remote.view(&worker, preview.as_ref(), deployment.as_ref())["preview_urls_enabled"],
            false
        );
        assert_eq!(
            remote.start(request("v1", None, None)).await.unwrap_err().0,
            StatusCode::CONFLICT
        );
        assert!(provider.lock().await.mutations.is_empty());
        task.abort();
    }

    #[tokio::test]
    async fn default_disabled_and_routes_require_admin() {
        use crate::test_support::{admin_get, status_of, TestHarness};
        use tower::ServiceExt;
        let harness = TestHarness::new();
        let path = "/api/cloudflare-preview";
        assert_eq!(
            status_of(harness.admin_router(), admin_get(path, &[])).await,
            401
        );
        let response = harness
            .admin_router()
            .oneshot(admin_get(
                path,
                &[("X-Kaien-CLI-Token", &harness.state.config.cli_token)],
            ))
            .await
            .unwrap();
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"configured":false})
        );
        let mut cfg = config();
        cfg.worker_id = "../../other-worker".into();
        assert!(!config_valid(&cfg));
    }
}
