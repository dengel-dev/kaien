//! Browser-only ingress. No admin routes, controller cookies or promotion authority.
use super::*;
use axum::{
    body::Body,
    extract::Request,
    http::{header, HeaderMap, Method, Uri},
    response::Html,
    Router,
};
use std::{net::SocketAddr, sync::Mutex, time::Instant};

const COOKIE: &str = "__Host-kaien-preview";
const START: &str = "/.kaien/start";

struct Grant {
    preview: Uuid,
    actor: [u8; 32],
    expires: Instant,
    single_use: bool,
}

#[derive(Default)]
pub(crate) struct Sessions(Mutex<BTreeMap<Uuid, Grant>>);

impl Sessions {
    fn issue(&self, preview: Uuid, actor: [u8; 32], single_use: bool) -> Result<Uuid> {
        let mut grants = self
            .0
            .lock()
            .map_err(|_| anyhow!("Session store unavailable"))?;
        let now = Instant::now();
        grants.retain(|_, g| g.expires > now);
        ensure!(grants.len() < 1024, "Too many browser sessions");
        let token = Uuid::new_v4();
        grants.insert(
            token,
            Grant {
                preview,
                actor,
                expires: now + Duration::from_secs(if single_use { 30 } else { 900 }),
                single_use,
            },
        );
        Ok(token)
    }

    fn validate(&self, token: Uuid, id: Uuid, single_use: bool) -> Option<[u8; 32]> {
        let mut grants = self.0.lock().ok()?;
        let g = grants.get(&token)?;
        if g.expires <= Instant::now() || g.preview != id || g.single_use != single_use {
            return None;
        }
        let actor = g.actor;
        if single_use {
            grants.remove(&token);
        }
        drop(grants);
        crate::auth::session_active(actor).then_some(actor)
    }
}

fn authority(s: &AppState, id: Uuid) -> Result<String> {
    let web = s
        .config
        .preview_web
        .as_ref()
        .context("Web previews disabled")?;
    let domain = &web.domain;
    ensure!(
        domain.len() <= 215
            && domain.contains('.')
            && domain.split('.').all(|label| !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')),
        "Invalid preview domain"
    );
    for host in std::iter::once(&s.config.domain).chain(&s.config.admin_aliases) {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        ensure!(
            host != *domain
                && !host.ends_with(&format!(".{domain}"))
                && !domain.ends_with(&format!(".{host}")),
            "Use a separate preview domain"
        );
    }
    let port = web.bind.port();
    ensure!(port != 0, "Choose a fixed preview TLS port");
    Ok(if port == 443 {
        format!("{id}.{domain}")
    } else {
        format!("{id}.{domain}:{port}")
    })
}

fn current(s: &AppState, id: Uuid) -> Result<Item> {
    let mut db = Ledger::read(s)?;
    let p = db.items.remove(&id).context("Unknown preview")?;
    ensure!(
        p.web_port.is_some()
            && p.status == "ready"
            && !p.cleaned
            && p.expires_at > Utc::now()
            && db.target(&p.source).latest == Some(id),
        "Inactive preview"
    );
    recheck_policy(s, &p)?;
    Ok(p)
}

/// The fragment is consumed by our own bootstrap, never by the upstream.
pub async fn launch(
    State(s): State<AppState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<Uuid>,
) -> Response {
    let Actor::Session(session) = actor else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let (Ok(host), Ok(_)) = (authority(&s, id), current(&s, id)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(ticket) = s.preview_sessions.issue(id, session, true) else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    // A cross-origin 303 on the panel form is forbidden by form-action 'self'.
    // Finish the POST on the admin origin, then open the strictly validated host.
    Html(format!(
        r#"<!doctype html><meta name="referrer" content="no-referrer"><title>Opening preview</title>
<script>location.replace("https://{host}{START}#{ticket}")</script>"#
    ))
    .into_response()
}

pub fn router(s: AppState) -> Result<Router> {
    authority(&s, Uuid::nil())?;
    Ok(Router::new().fallback(serve).with_state(s))
}

fn host_id(s: &AppState, uri: &Uri, headers: &HeaderMap) -> Option<Uuid> {
    let mut hosts = headers.get_all(header::HOST).iter();
    let host = hosts.next().map(|h| h.to_str().unwrap_or_default());
    let authority = uri.authority().map(|a| a.as_str());
    if hosts.next().is_some() || host.zip(authority).is_some_and(|(x, y)| x != y) {
        return None;
    }
    let name = authority.or(host)?;
    let id = Uuid::parse_str(name.split_once('.')?.0).ok()?;
    (self::authority(s, id).ok()? == name).then_some(id)
}

async fn serve(State(s): State<AppState>, r: Request) -> Response {
    dispatch(s, r, async |state: &AppState, item: &Item| {
        runtime::address(&state.docker, item, "web").await
    })
    .await
}

async fn dispatch(
    s: AppState,
    r: Request,
    resolve: impl AsyncFnOnce(&AppState, &Item) -> Result<std::net::Ipv4Addr>,
) -> Response {
    let mut response = match handle(&s, r, resolve).await {
        Ok(v) => v,
        Err(status) => status.into_response(),
    };
    for (name,value) in [
        ("cache-control","private, no-store"),
        ("referrer-policy","no-referrer"),
        ("x-content-type-options","nosniff"),
        ("cross-origin-opener-policy","same-origin"),
        ("cross-origin-resource-policy","same-origin"),
        ("content-security-policy","default-src 'self'; style-src 'self' 'unsafe-inline'; script-src 'self' 'unsafe-inline'; img-src 'self' data:; worker-src 'none'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'; object-src 'none'"),
    ] {response.headers_mut().insert(name,axum::http::HeaderValue::from_static(value));}
    response
}

async fn handle(
    s: &AppState,
    r: Request,
    resolve: impl AsyncFnOnce(&AppState, &Item) -> Result<std::net::Ipv4Addr>,
) -> Result<Response, StatusCode> {
    let id = host_id(s, r.uri(), r.headers()).ok_or(StatusCode::NOT_FOUND)?;
    if r.uri().path() == START {
        if r.method() == Method::GET {
            return Ok(Html(r#"<!doctype html><meta charset="utf-8"><title>Opening private preview</title>
<p>Opening private preview…</p><script>
const ticket=location.hash.slice(1);
history.replaceState(null,"",location.pathname);
fetch(location.pathname,{method:"POST",body:ticket,redirect:"error"})
.then(r=>{if(!r.ok)throw Error(); location.replace("/")})
.catch(()=>document.querySelector("p").textContent="Preview unavailable. Open it again from Kaien.");
</script>"#).into_response());
        }
        if r.method() != Method::POST {
            return Err(StatusCode::METHOD_NOT_ALLOWED);
        }
        let raw = tokio::time::timeout(
            Duration::from_secs(3),
            axum::body::to_bytes(r.into_body(), 36),
        )
        .await
        .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
        .map_err(|_| StatusCode::BAD_REQUEST)?;
        let ticket = Uuid::try_parse_ascii(&raw).map_err(|_| StatusCode::FORBIDDEN)?;
        let actor = s
            .preview_sessions
            .validate(ticket, id, true)
            .ok_or(StatusCode::FORBIDDEN)?;
        current(s, id).map_err(|_| StatusCode::NOT_FOUND)?;
        let token = s
            .preview_sessions
            .issue(id, actor, false)
            .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
        return Ok((
            StatusCode::NO_CONTENT,
            [(
                header::SET_COOKIE,
                format!("{COOKIE}={token}; Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age=900"),
            )],
        )
            .into_response());
    }
    if !matches!(*r.method(), Method::GET | Method::HEAD) {
        return Err(StatusCode::METHOD_NOT_ALLOWED);
    }
    let mut cookies = r
        .headers()
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|v| v.trim().split_once('='))
        .filter(|(k, _)| *k == COOKIE);
    let token = cookies
        .next()
        .and_then(|(_, v)| Uuid::parse_str(v).ok())
        .ok_or(StatusCode::UNAUTHORIZED)?;
    if cookies.next().is_some() || s.preview_sessions.validate(token, id, false).is_none() {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let p = current(s, id).map_err(|_| StatusCode::NOT_FOUND)?;
    let decision = p
        .routing
        .as_ref()
        .map(|plan| plan.evaluate(r.uri().path()))
        .transpose()
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let mut response = if let Some(decision) = decision {
        let path = match r.uri().query() {
            Some(query) => format!("{}?{query}", decision.path),
            None => decision.path,
        };
        let response = if let Some(code) = decision.redirect_status {
            let status = StatusCode::from_u16(code).map_err(|_| StatusCode::BAD_GATEWAY)?;
            let location =
                axum::http::HeaderValue::from_str(&path).map_err(|_| StatusCode::BAD_REQUEST)?;
            (status, [(header::LOCATION, location)]).into_response()
        } else {
            let uri: Uri = path.parse().map_err(|_| StatusCode::BAD_REQUEST)?;
            let ip = resolve(s, &p).await.map_err(|_| StatusCode::BAD_GATEWAY)?;
            let addr = SocketAddr::new(ip.into(), p.web_port.ok_or(StatusCode::NOT_FOUND)?);
            forward(addr, r.method(), &uri)
                .await
                .map_err(|_| StatusCode::BAD_GATEWAY)?
        };
        let mut response = response;
        for (name, value) in decision.headers {
            let name = axum::http::HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| StatusCode::BAD_GATEWAY)?;
            let value =
                axum::http::HeaderValue::from_str(&value).map_err(|_| StatusCode::BAD_GATEWAY)?;
            response.headers_mut().insert(name, value);
        }
        response
    } else {
        let ip = resolve(s, &p).await.map_err(|_| StatusCode::BAD_GATEWAY)?;
        let addr = SocketAddr::new(ip.into(), p.web_port.ok_or(StatusCode::NOT_FOUND)?);
        forward(addr, r.method(), r.uri())
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?
    };
    current(s, id).map_err(|_| StatusCode::NOT_FOUND)?;
    // The outer listener applies its security headers to every response.
    response.headers_mut().remove(header::SET_COOKIE);
    Ok(response)
}

pub(super) fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()?)
}

async fn forward(addr: SocketAddr, method: &Method, uri: &Uri) -> Result<Response> {
    let path = uri.path_and_query().context("Missing path")?.as_str();
    ensure!(
        path.starts_with('/') && !path.contains('\\'),
        "Invalid path"
    );
    // Construct a fresh request, including neither browser headers nor a request body.
    let mut upstream = client()?
        .request(method.clone(), format!("http://{addr}{path}"))
        .send()
        .await?;
    ensure!(!upstream.status().is_redirection(), "Upstream redirect");
    let mut response = Response::builder().status(upstream.status());
    if let Some(mime) = upstream.headers().get(header::CONTENT_TYPE) {
        response = response.header(header::CONTENT_TYPE, mime);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = upstream.chunk().await? {
        ensure!(
            bytes.len() + chunk.len() <= 8 * 1024 * 1024,
            "Asset exceeds preview limit"
        );
        bytes.extend(chunk);
    }
    Ok(response.body(Body::from(bytes))?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{auth, test_support::TestHarness};
    use kaien_state::models::WebPreviewListener;
    use tower::ServiceExt;

    fn fixture(port: u16, app_port: u16) -> (TestHarness, Uuid) {
        let mut h = super::super::tests::configured();
        let config = std::sync::Arc::make_mut(&mut h.state.config);
        config.preview_web = Some(WebPreviewListener {
            domain: "preview.test".into(),
            bind: ([127, 0, 0, 1], port).into(),
            certificate: Default::default(),
            key: Default::default(),
        });
        config.preview_sources.get_mut("garden").unwrap().web_port = Some(app_port);
        let id = super::super::tests::seed(&h.state).id;
        let mut db = Ledger::read(&h.state).unwrap();
        db.items.get_mut(&id).unwrap().web_port = Some(app_port);
        db.save(&h.state).unwrap();
        (h, id)
    }

    #[tokio::test]
    async fn translated_routes_require_session_and_preserve_query() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let upstream = Router::new()
            .fallback(|r: Request| async move { (StatusCode::OK, r.uri().to_string()) });
        let task = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let (h, id) = fixture(8443, port);
        let s = &h.state;
        let mut db = Ledger::read(s).unwrap();
        db.items.get_mut(&id).unwrap().routing = Some(serde_json::from_value(json!({
            "rules":[
                {"kind":"redirects","rule":{"source":"/old","destination":"/new","permanent":false}},
                {"kind":"rewrites","rule":{"source":"/welcome","destination":"/"}},
                {"kind":"headers","rule":{"source":"/welcome","headers":[{"key":"X-Robots-Tag","value":"noindex"}]}}
            ],"clean_urls":false,"trailing_slash":null
        })).unwrap());
        db.save(s).unwrap();
        let login = auth::create_internal_session();
        use sha2::{Digest, Sha256};
        let actor = Sha256::digest(login.as_bytes()).into();
        let token = s.preview_sessions.issue(id, actor, false).unwrap();
        let request = |path: &str, authenticated: bool| {
            let mut request =
                axum::http::Request::get(path).header("host", authority(s, id).unwrap());
            if authenticated {
                request = request.header("cookie", format!("{COOKIE}={token}"));
            }
            dispatch(
                s.clone(),
                request.body(Body::empty()).unwrap(),
                async |_, _| Ok(std::net::Ipv4Addr::LOCALHOST),
            )
        };
        assert_eq!(
            request("/old?q=one", false).await.status(),
            StatusCode::UNAUTHORIZED
        );
        let redirect = request("/old?q=one", true).await;
        assert_eq!(redirect.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(redirect.headers()[header::LOCATION], "/new?q=one");
        let rewritten = request("/welcome?q=one", true).await;
        assert_eq!(rewritten.headers()["x-robots-tag"], "noindex");
        assert_eq!(
            axum::body::to_bytes(rewritten.into_body(), 1024)
                .await
                .unwrap(),
            "/?q=one"
        );
        assert_eq!(
            request("/%2e%2e/private", true).await.status(),
            StatusCode::BAD_REQUEST
        );
        auth::logout(&login);
        task.abort();
    }

    #[tokio::test]
    async fn web_preview_is_bound_to_login_host_and_current_revision() {
        let (h, id) = fixture(8443, 8080);
        let s = &h.state;
        let token = auth::create_internal_session();
        let open = |authenticated: bool| {
            let mut r = axum::http::Request::post(format!("/api/previews/{id}/browse"));
            if authenticated {
                r = r.header("cookie", format!("kaien_session={token}"));
            }
            crate::admin_router(s.clone()).oneshot(r.body(Body::empty()).unwrap())
        };
        assert_eq!(
            open(false).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        let redirect = open(true).await.unwrap();
        assert_eq!(redirect.status(), StatusCode::OK);
        let html = axum::body::to_bytes(redirect.into_body(), 1024)
            .await
            .unwrap();
        let location = std::str::from_utf8(&html).unwrap();
        assert!(!location.contains(&token));
        let ticket = location
            .split_once('#')
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap()
            .to_owned();
        let browse = |id: Uuid, post: bool, cookie: &str| {
            let host = authority(s, id).unwrap();
            let req = if post {
                axum::http::Request::post(START)
            } else {
                axum::http::Request::get("/")
            };
            router(s.clone()).unwrap().oneshot(
                req.header("host", host)
                    .header("cookie", cookie)
                    .body(Body::from(ticket.clone()))
                    .unwrap(),
            )
        };
        assert_eq!(
            browse(id, false, "").await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            browse(Uuid::new_v4(), true, "").await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        let grant = browse(id, true, "").await.unwrap();
        assert_eq!(grant.status(), StatusCode::NO_CONTENT);
        let cookie = grant.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        assert_eq!(
            browse(id, true, "").await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            browse(Uuid::new_v4(), false, cookie)
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert!(execute(s, &Actor::Cli, json!({"action":"request","id":id}))
            .await
            .is_err());
        assert!(
            execute(s, &Actor::Cli, json!({"action":"create","source":"garden"}))
                .await
                .is_err()
        );
        let mut db = Ledger::read(s).unwrap();
        db.targets.get_mut("garden").unwrap().latest = None;
        db.save(s).unwrap();
        assert_eq!(
            browse(id, false, cookie).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        db.targets.get_mut("garden").unwrap().latest = Some(id);
        db.items.get_mut(&id).unwrap().expires_at = Utc::now() - chrono::Duration::seconds(1);
        db.save(s).unwrap();
        assert_eq!(
            browse(id, false, cookie).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        auth::logout(&token);
        assert_eq!(
            browse(id, false, cookie).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn only_content_type_and_body_cross_the_app_boundary() {
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        let app = Router::new().fallback(|r: Request| async move {
            assert_eq!(r.uri(), "/app.js?v=3");
            assert!(r.headers().get(header::COOKIE).is_none());
            assert!(r.headers().get(header::AUTHORIZATION).is_none());
            (
                [
                    ("content-type", "text/javascript"),
                    ("set-cookie", "bad=true"),
                    ("access-control-allow-origin", "*"),
                ],
                "ok",
            )
        });
        let task = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let response = forward(address, &Method::GET, &"/app.js?v=3".parse().unwrap())
            .await
            .unwrap();
        assert_eq!(response.headers().len(), 1);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "text/javascript");
        task.abort();
    }
    #[tokio::test]
    #[ignore = "requires Python Playwright and Chromium"]
    async fn browser_preview() {
        run_browser(false).await;
    }

    #[tokio::test]
    #[ignore = "requires Python Playwright and Chromium"]
    async fn browser_migration() {
        run_browser(true).await;
    }

    async fn run_browser(migration: bool) {
        use axum_server::tls_rustls::RustlsConfig;
        use std::{io::Write, process::Stdio};
        let app = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let listener = || {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.set_nonblocking(true).unwrap();
            l
        };
        let tls = listener();
        let admin = listener();
        let admin_port = admin.local_addr().unwrap().port();
        let (mut h, id) = fixture(
            tls.local_addr().unwrap().port(),
            app.local_addr().unwrap().port(),
        );
        let source = tempfile::tempdir().unwrap();
        let inputs = tempfile::tempdir().unwrap();
        let input_file = inputs.path().join("preview.env");
        let mut commit = String::new();
        if migration {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(
                source.path().join("package.json"),
                r#"{"dependencies":{"next":"1"},"scripts":{"build":"next build"}}"#,
            )
            .unwrap();
            std::fs::write(source.path().join("page.jsx"), "process.env.GREETING").unwrap();
            let git = |args: &[&str]| {
                let result = std::process::Command::new("git")
                    .current_dir(source.path())
                    .args(args)
                    .output()
                    .unwrap();
                assert!(result.status.success());
                String::from_utf8(result.stdout).unwrap().trim().to_owned()
            };
            git(&["init", "-b", "main"]);
            git(&["add", "package.json", "page.jsx"]);
            git(&[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-m",
                "fixture",
            ]);
            commit = git(&["rev-parse", "HEAD"]);
            std::fs::write(&input_file, "GREETING=first\n").unwrap();
            std::fs::set_permissions(&input_file, std::fs::Permissions::from_mode(0o600)).unwrap();
            let cfg = std::sync::Arc::make_mut(&mut h.state.config);
            let garden = cfg.preview_sources.get_mut("garden").unwrap();
            garden.repository = source.path().to_str().unwrap().into();
            garden.vercel = true;
            garden.preview_env_file = Some(input_file.clone());
            let mut blocked = garden.clone();
            blocked.preview_env_file = None;
            cfg.preview_sources.insert("blocked".into(), blocked);
            let mut db = Ledger::read(&h.state).unwrap();
            let item = db.items.get_mut(&id).unwrap();
            item.commit = commit.clone();
            item.repository = "local".into();
            item.policy_hash = digest(&h.state.config.preview_sources["garden"]).unwrap();
            db.save(&h.state).unwrap();
        }
        let host = authority(&h.state, id).unwrap();
        let cert =
            rcgen::generate_simple_self_signed(vec!["kaien.test".into(), "*.preview.test".into()])
                .unwrap();
        let config = RustlsConfig::from_pem(
            cert.cert.pem().into_bytes(),
            cert.signing_key.serialize_pem().into_bytes(),
        )
        .await
        .unwrap();
        let admin_server = axum_server::from_tcp_rustls(admin, config.clone()).unwrap();
        let preview_server = axum_server::from_tcp_rustls(tls, config).unwrap();
        let admin_router = crate::admin_router(h.state.clone());
        let ingress = Router::new()
            .fallback(|State(s): State<AppState>, r: Request| async move {
                dispatch(s, r, async |_: &AppState, _: &Item| {
                    Ok(std::net::Ipv4Addr::LOCALHOST)
                })
                .await
            })
            .with_state(h.state.clone());
        let upstream=Router::new().fallback(|r:Request|async move{
            assert!(!r.headers().contains_key("cookie") && !r.headers().contains_key("authorization"));
            let (kind,body)=match r.uri().to_string().as_str(){
                "/"=>("text/html",r#"<link rel="stylesheet" href="/style.css"><main>web preview</main><script src="/app.js"></script>"#),
                "/style.css"=>("text/css","main{color:darkgreen}"),
                "/app.js"=>("text/javascript","document.querySelector('main').dataset.ready='yes';"),
                "/nested/page?q=ok"=>("text/html","<main>nested</main>"),
                _=>("text/plain",""),
            };
            ([("content-type",kind),("set-cookie","unexpected=1")],body)
        });
        tokio::spawn(async move { axum::serve(app, upstream).await.unwrap() });
        tokio::spawn(admin_server.serve(admin_router.into_make_service()));
        tokio::spawn(preview_server.serve(ingress.into_make_service()));
        let login = auth::create_internal_session();
        let input = json!({"host":host,"admin":admin_port,"login":login,"id":id,
            "commit":commit,"input_file":input_file})
        .to_string();
        let result = tokio::task::spawn_blocking(move || {
            let mut child = std::process::Command::new("python3")
                .arg(if migration {
                    "../../scripts/test-vercel-browser.py"
                } else {
                    "../../scripts/test-web-preview.py"
                })
                .stdin(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.as_bytes())
                .unwrap();
            child.wait().unwrap()
        })
        .await
        .unwrap();
        auth::logout(&login);
        assert!(result.success());
    }
}
