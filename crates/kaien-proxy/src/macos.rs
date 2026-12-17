use crate::handle::ProxyHandle;
use crate::routing::normalize_host;
use anyhow::Result;
use axum::{
    body::Body,
    extract::{Host, State},
    http::{Request, Response, StatusCode},
    Router,
};
use http_body_util::BodyExt;

use hyper_util::client::legacy::{connect::HttpConnector, Client};
use std::net::SocketAddr;
use tracing::warn;

type HyperClient = Client<HttpConnector, Body>;

pub struct MacOsProxy {
    pub handle: ProxyHandle,
    pub listen_addr: SocketAddr,
}

impl MacOsProxy {
    pub fn new(handle: ProxyHandle, listen_addr: SocketAddr) -> Self {
        Self {
            handle,
            listen_addr,
        }
    }

    /// Spawn the proxy in the background.
    pub async fn run(self) -> Result<()> {
        let client: HyperClient =
            Client::builder(hyper_util::rt::TokioExecutor::new()).build_http();

        #[derive(Clone)]
        struct ProxyState {
            handle: ProxyHandle,
            client: HyperClient,
        }

        let state = ProxyState {
            handle: self.handle,
            client,
        };

        let app = Router::new()
            .fallback(|State(state): State<ProxyState>, Host(host): Host, mut req: Request<Body>| async move {
                let domain = normalize_host(&host);
                let path = req.uri().path();

                let active=if let Some(gate)=state.handle.routes.fallback_gate(&domain,path){
                    match gate.enter().await{
                        Some(request)=>Some(request),
                        None=>return Response::builder().status(StatusCode::SERVICE_UNAVAILABLE).body(Body::empty()).unwrap()
                    }
                }else{None};
                let resolved = state.handle.routes.load().acquire(&domain, path);
                let ((upstream,_),lease) = match resolved {
                    Some(value) => value,
                    None => {
                        warn!("No route for domain '{}' path '{}'", domain, path);
                        return Response::builder()
                            .status(StatusCode::BAD_GATEWAY)
                            .body(Body::from("No route for this domain+path"))
                            .unwrap();
                    }
                };

                // Rewrite URI to upstream
                let path_and_query = req.uri()
                    .path_and_query()
                    .map(|pq| pq.as_str())
                    .unwrap_or("/");

                let upstream_uri = format!("http://{}{}", upstream, path_and_query);
                *req.uri_mut() = upstream_uri.parse().unwrap();

                match state.client.request(req).await {
                    Ok(resp) => {
                        let (parts, body) = resp.into_parts();
                        Response::from_parts(parts, axum::body::Body::new(body.map_frame(move |frame| {
                            let _keep_alive = (&lease,&active);
                            frame
                        })))
                    }
                    Err(e) => {
                        tracing::error!("Proxy error for {}: {}", domain, e);
                        Response::builder()
                            .status(StatusCode::BAD_GATEWAY)
                            .body(Body::from("Upstream error"))
                            .unwrap()
                    }
                }
            })
            .with_state(state);

        let listener = tokio::net::TcpListener::bind(self.listen_addr).await?;
        tracing::info!("macOS proxy stub listening on {}", self.listen_addr);
        axum::serve(listener, app).await?;
        Ok(())
    }
}
