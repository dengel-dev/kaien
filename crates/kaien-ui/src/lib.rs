use axum::{
    body::Body,
    extract::Request,
    http::{header, Response, StatusCode},
    response::IntoResponse,
};
use include_dir::{include_dir, Dir};

/// The SvelteKit build output, embedded into the binary at compile time.
/// Run `make build-ui` before `cargo build` to populate ui/build/.
static UI_DIR: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/../../ui/build");

/// Serve the SvelteKit index.html (SPA entrypoint and fallback route).
pub async fn serve_ui() -> impl IntoResponse {
    match UI_DIR.get_file("index.html") {
        Some(file) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .body(Body::from(file.contents().to_vec()))
            .unwrap(),
        None => {
            // UI not built yet — show helpful dev message
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                .body(Body::from(DEV_PLACEHOLDER.as_bytes().to_vec()))
                .unwrap()
        }
    }
}

/// Serve static assets from the embedded UI build.
///
/// # Path resolution
/// Axum's wildcard extractor for `/_app/*path` strips the `/_app/` prefix and
/// gives only the remainder (e.g. `immutable/entry/start.js`). However the
/// embedded `UI_DIR` is rooted at `ui/build/`, where the file actually lives at
/// `_app/immutable/entry/start.js`. Using the full request URI and stripping
/// only the leading `/` gives the correct lookup key for both `/_app/*` and
/// `/assets/*` routes.
pub async fn serve_static(req: Request) -> impl IntoResponse {
    // Strip the leading `/` to get the relative path within UI_DIR.
    // e.g. `/_app/immutable/…` → `_app/immutable/…`
    let uri_path = req.uri().path();
    let path = uri_path.trim_start_matches('/');

    match UI_DIR.get_file(path) {
        Some(file) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, mime.as_ref())
                // Only content-hashed Vite paths can be immutable across upgrades.
                .header(
                    header::CACHE_CONTROL,
                    if path.starts_with("_app/immutable/") {
                        "public, max-age=31536000, immutable"
                    } else {
                        "no-cache"
                    },
                )
                .body(Body::from(file.contents().to_vec()))
                .unwrap()
        }
        None => Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::from("Not found"))
            .unwrap(),
    }
}

const DEV_PLACEHOLDER: &str = r#"<!DOCTYPE html>
<html>
<head>
  <title>Kaien — UI not built</title>
  <style>
    body { font-family: monospace; background: #151711; color: #e2e2e2; display: flex;
           align-items: center; justify-content: center; height: 100vh; margin: 0; }
    .box { text-align: center; }
    h1 { color: #c9f227; font-size: 2rem; }
    code { background: #1a1a1a; padding: 0.4em 0.8em; border-radius: 4px; }
  </style>
</head>
<body>
  <div class="box">
    <h1>Kaien by Dengel</h1>
    <p>UI not built yet. Run:</p>
    <p><code>make build-ui</code></p>
    <p>then restart kaien.</p>
  </div>
</body>
</html>"#;
