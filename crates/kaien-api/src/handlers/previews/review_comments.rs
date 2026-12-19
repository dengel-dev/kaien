//! Optional GitHub PR comment projection. The authenticated GitHub user owns
//! the marker. A retry searches before writing, including after a lost response.
use super::*;
use reqwest::Method;
use std::time::Duration;

const API: &str = "https://api.github.com";
const MAX_PAGES: u32 = 10;

fn repository_path(repository: &str) -> Result<String> {
    let path = repository
        .strip_prefix("https://github.com/")
        .and_then(|s| s.strip_suffix(".git").or(Some(s)))
        .context("Invalid GitHub repository")?;
    let (owner, repo) = path.split_once('/').context("Invalid GitHub repository")?;
    ensure!(
        !owner.is_empty()
            && !repo.is_empty()
            && owner
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            && repo
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
            && repo != "."
            && repo != "..",
        "Invalid GitHub repository"
    );
    Ok(format!("{owner}/{repo}"))
}

fn dashboard_origin(raw: &str) -> Result<String> {
    let url = reqwest::Url::parse(raw).context("Invalid dashboard origin")?;
    ensure!(
        url.scheme() == "https"
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none(),
        "Use an HTTPS dashboard origin"
    );
    Ok(url.origin().ascii_serialization())
}

fn marker(name: &str) -> String {
    format!("<!-- kaien-preview:{name} -->")
}

fn comment_body(name: &str, event: &GithubEvent, item: Option<&Item>, origin: &str) -> String {
    let mut body = format!(
        "{}\n### Kaien private preview\n\nCommit: `{}`\n",
        marker(name),
        event.commit
    );
    if event.action == "closed" {
        body.push_str("\nPreview closed.\n");
    } else if let Some(item) = item.filter(|p| p.commit == event.commit) {
        body.push_str(&format!(
            "Status: `{}`\nExpires: {}\n",
            item.status,
            item.expires_at.to_rfc3339()
        ));
        body.push_str(&format!(
            "Checks: route `{:?}`, worker `{:?}`, runtime `{:?}`\n",
            item.checks.route, item.checks.worker, item.checks.runtime
        ));
        if item.status == "ready" && item.expires_at > Utc::now() {
            body.push_str(&format!(
                "\n[Open review in Kaien]({origin}/previews?id={}) · Sign-in required.\n",
                item.id
            ));
        } else {
            body.push_str("\nPreview unavailable. Check the controller for details.\n");
        }
    } else {
        body.push_str("\nPreview unavailable. Check the controller for details.\n");
    }
    body
}

async fn request(
    client: &reqwest::Client,
    api: &str,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Result<Value> {
    let mut req = client.request(method, format!("{api}{path}"));
    if let Some(body) = body {
        req = req.json(&body);
    }
    // Never propagate provider response text or request headers.
    let response = req
        .send()
        .await
        .map_err(|_| anyhow!("GitHub request failed"))?;
    ensure!(response.status().is_success(), "GitHub request rejected");
    response
        .json()
        .await
        .map_err(|_| anyhow!("Invalid GitHub response"))
}

pub(super) async fn sync(s: &AppState, name: &str) -> Result<()> {
    sync_at(s, name, API).await
}

async fn sync_at(s: &AppState, name: &str, api: &str) -> Result<()> {
    let (cfg, _) = configured_source(s, name).context("Unknown source")?;
    let Some(token_file) = &cfg.github_review_token_file else {
        return Ok(());
    };
    let origin = dashboard_origin(
        cfg.github_review_origin
            .as_deref()
            .context("Missing dashboard origin")?,
    )?;
    let repo = repository_path(&cfg.repository)?;
    let (event, item, last_digest) = {
        let _guard = s.preview_lock.lock().await;
        let db = Ledger::read(s)?;
        let target = db.target(name);
        let Some(event) = target.github_event else {
            return Ok(());
        };
        let item = target.latest.and_then(|id| db.items.get(&id)).cloned();
        (event, item, target.github_review_digest)
    };
    let body = comment_body(name, &event, item.as_ref(), &origin);
    let projection_digest = digest(&(&repo, event.number, &body))?;
    if last_digest.as_deref() == Some(projection_digest.as_str()) {
        return Ok(());
    }
    let token = kaien_build::private_input(token_file)?;
    let mut auth = axum::http::HeaderValue::from_str(&format!("Bearer {token}"))?;
    auth.set_sensitive(true);
    let client = reqwest::Client::builder()
        .default_headers(reqwest::header::HeaderMap::from_iter([
            (reqwest::header::AUTHORIZATION, auth),
            (
                reqwest::header::ACCEPT,
                reqwest::header::HeaderValue::from_static("application/vnd.github+json"),
            ),
        ]))
        .user_agent("kaien-preview")
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| anyhow!("Cannot create GitHub client"))?;
    let user = request(&client, api, Method::GET, "/user", None).await?;
    let user_id = user["id"].as_u64().context("GitHub identity unavailable")?;
    let path = format!("/repos/{repo}/issues/{}/comments", event.number);
    let mut found = None;
    let mut complete = false;
    for page in 1..=MAX_PAGES {
        let list = request(
            &client,
            api,
            Method::GET,
            &format!("{path}?per_page=100&page={page}"),
            None,
        )
        .await?;
        let comments = list.as_array().context("Invalid GitHub comments")?;
        for c in comments {
            if c["user"]["id"].as_u64() == Some(user_id)
                && c["body"]
                    .as_str()
                    .is_some_and(|s| s.starts_with(&marker(name)))
            {
                found = Some((
                    c["id"].as_u64().context("Invalid comment ID")?,
                    c["body"].as_str().unwrap_or("").to_owned(),
                ));
            }
        }
        if comments.len() < 100 {
            complete = true;
            break;
        }
    }
    ensure!(complete, "GitHub comment search limit reached");
    let payload = json!({"body":body});
    if let Some((id, previous)) = found {
        if previous != body {
            request(
                &client,
                api,
                Method::PATCH,
                &format!("/repos/{repo}/issues/comments/{id}"),
                Some(payload),
            )
            .await?;
        }
    } else {
        request(&client, api, Method::POST, &path, Some(payload)).await?;
    }
    // Record a successful projection only if its source event is still current.
    let _guard = s.preview_lock.lock().await;
    let mut db = Ledger::read(s)?;
    if let Some(target) = db.targets.get_mut(name) {
        if target.github_event.as_ref().is_some_and(|last| {
            last.number == event.number
                && last.updated_at == event.updated_at
                && last.action == event.action
                && last.commit == event.commit
        }) {
            target.github_review_digest = Some(projection_digest);
            db.save(s)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn github_comment_lifecycle_is_idempotent_and_removes_expired_links() {
        use axum::{extract::Request, Router};
        use std::{
            os::unix::fs::PermissionsExt,
            sync::{Arc, Mutex},
        };
        #[derive(Default)]
        struct Comments {
            comments: Vec<Value>,
            posts: usize,
            patches: usize,
        }
        let state = Arc::new(Mutex::new(Comments::default()));
        let server_state = state.clone();
        let app = Router::new().fallback(move |r: Request| {
            let state = server_state.clone();
            async move {
                assert_eq!(r.headers()["authorization"], "Bearer synthetic-token");
                let method = r.method().clone();
                let path = r.uri().path().to_owned();
                let db = state.lock().unwrap();
                if path == "/user" {
                    return axum::Json(json!({"id":7}));
                }
                if method == axum::http::Method::GET {
                    assert_eq!(path, "/repos/acme/app/issues/12/comments");
                    return axum::Json(json!(db.comments));
                }
                // Read the body before taking the mutex across an await.
                drop(db);
                let bytes = axum::body::to_bytes(r.into_body(), 8192).await.unwrap();
                let body: Value = serde_json::from_slice(&bytes).unwrap();
                let mut db = state.lock().unwrap();
                if method == axum::http::Method::POST {
                    assert_eq!(path, "/repos/acme/app/issues/12/comments");
                    db.posts += 1;
                    db.comments
                        .push(json!({"id":100,"user":{"id":7},"body":body["body"]}));
                } else {
                    assert_eq!(method, axum::http::Method::PATCH);
                    assert_eq!(path, "/repos/acme/app/issues/comments/100");
                    db.patches += 1;
                    let comment = db.comments.iter_mut().find(|c| c["id"] == 100).unwrap();
                    comment["body"] = body["body"].clone();
                }
                axum::Json(json!({"id":100}))
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let token = dir.path().join("token");
        std::fs::write(&token, "synthetic-token").unwrap();
        std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600)).unwrap();
        let mut h = super::super::tests::configured();
        let cfg = std::sync::Arc::make_mut(&mut h.state.config)
            .preview_sources
            .get_mut("garden")
            .unwrap();
        cfg.repository = "https://github.com/acme/app.git".into();
        cfg.branch = "*".into();
        cfg.github_webhook_secret_file = Some(dir.path().join("unused"));
        cfg.github_review_token_file = Some(token);
        cfg.github_review_origin = Some("https://kaien.example".into());
        let item = super::super::tests::seed(&h.state);
        let name = "garden-pr-12";
        let event = GithubEvent {
            number: 12,
            updated_at: Utc::now(),
            action: "opened".into(),
            commit: item.commit.clone(),
            head_ref: Some("feature/test".into()),
            before: None,
            pending: false,
        };
        let mut db = Ledger::read(&h.state).unwrap();
        db.items.get_mut(&item.id).unwrap().source = name.into();
        db.targets.remove("garden");
        db.targets.insert(
            name.into(),
            Target {
                latest: Some(item.id),
                github_event: Some(event),
                ..Default::default()
            },
        );
        db.save(&h.state).unwrap();
        sync_at(&h.state, name, &api).await.unwrap();
        sync_at(&h.state, name, &api).await.unwrap();
        // Simulate a lost acknowledgement before the local digest was saved.
        let mut db = Ledger::read(&h.state).unwrap();
        db.targets.get_mut(name).unwrap().github_review_digest = None;
        db.save(&h.state).unwrap();
        sync_at(&h.state, name, &api).await.unwrap();
        assert_eq!(state.lock().unwrap().posts, 1);
        assert_eq!(state.lock().unwrap().patches, 0);
        assert!(state.lock().unwrap().comments[0]["body"]
            .as_str()
            .unwrap()
            .contains("/previews?id="));
        let mut db = Ledger::read(&h.state).unwrap();
        db.items.get_mut(&item.id).unwrap().expires_at = Utc::now() - chrono::Duration::seconds(1);
        db.save(&h.state).unwrap();
        sync_at(&h.state, name, &api).await.unwrap();
        assert!(!state.lock().unwrap().comments[0]["body"]
            .as_str()
            .unwrap()
            .contains("/previews?id="));
        let mut db = Ledger::read(&h.state).unwrap();
        let t = db.targets.get_mut(name).unwrap();
        t.latest = None;
        t.github_event.as_mut().unwrap().action = "closed".into();
        db.save(&h.state).unwrap();
        sync_at(&h.state, name, &api).await.unwrap();
        let db = state.lock().unwrap();
        assert_eq!(db.posts, 1);
        assert_eq!(db.patches, 2);
        assert!(db.comments[0]["body"]
            .as_str()
            .unwrap()
            .contains("Preview closed"));
        server.abort();
    }

    #[test]
    fn only_fixed_github_paths_and_https_origins() {
        assert_eq!(
            repository_path("https://github.com/team/site.git").unwrap(),
            "team/site"
        );
        for bad in [
            "https://evil.test/team/site",
            "https://github.com/team/../site",
            "https://github.com/team/site?token=x",
            "https://github.com/team/%2e%2e",
        ] {
            assert!(repository_path(bad).is_err());
        }
        assert!(dashboard_origin("https://kaien.example").is_ok());
        assert!(dashboard_origin("https://kaien.example/?secret=x").is_err());
        assert!(dashboard_origin("http://kaien.example").is_err());
    }
}
