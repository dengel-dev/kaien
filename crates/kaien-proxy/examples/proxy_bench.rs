//! Isolated TLS benchmark only. No controller, Docker, persistent state or credentials.
#[cfg(any(test, target_os = "linux"))]
fn fixture_routes(mode: &str) -> anyhow::Result<String> {
    use std::fmt::Write;

    let mut routes = String::from("app.test");
    match mode {
        "0" => (),
        "1" => {
            routes.push_str(",app.test/v2/projects,app.test/v2/static,app.test/learn");
            for n in 0..1024 {
                write!(routes, ",app-{n}.test,app-{n}.test/api,app-{n}.test/assets")?;
            }
        }
        "10" | "1000" => {
            let count: usize = mode.parse()?;
            for n in 1..count {
                write!(routes, ",app-{n}.test")?;
            }
        }
        _ => anyhow::bail!("expected KAIEN_BENCH_ROUTES=0, 1, 10 or 1000"),
    }
    Ok(routes)
}

#[cfg(target_os = "linux")]
#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    use std::{io::BufRead, net::Ipv4Addr};
    let ip: Ipv4Addr = std::env::args().nth(1).unwrap_or_default().parse()?;
    anyhow::ensure!(ip.is_loopback() || ip.is_private(), "private fixture only");
    let handle = kaien_proxy::ProxyHandle::new();
    let mode = match std::env::var("KAIEN_BENCH_ROUTES") {
        Ok(mode) => mode,
        Err(std::env::VarError::NotPresent) => "0".into(),
        Err(e) => return Err(e.into()),
    };
    handle
        .add_route(fixture_routes(&mode)?, "127.0.0.1:19000".parse()?)
        .await;
    kaien_proxy::linux::run_pingora_proxy(
        handle.clone(),
        "127.0.0.1:18080".parse()?,
        (ip, 18443).into(),
        std::env::current_dir()?,
        vec![],
    )
    .await?;
    for line in std::io::stdin().lock().lines() {
        if line? == "stats" {
            let mut stats = handle.proxy_metrics();
            stats["benchmark_routes"] = handle.routes.read().await.len().into();
            println!("{stats}");
        }
    }
    std::process::exit(0)
}

#[cfg(not(target_os = "linux"))]
fn main() {
    panic!("requires Linux");
}

#[cfg(test)]
#[tokio::test]
async fn fixture_preserves_single_host_and_registers_all_expanded_routes() {
    assert_eq!(fixture_routes("0").unwrap(), "app.test");
    assert!(fixture_routes("2").is_err());
    let origin = "127.0.0.1:19000".parse().unwrap();
    let handle = kaien_proxy::ProxyHandle::new();
    handle.add_route(fixture_routes("1").unwrap(), origin).await;
    assert_eq!(handle.routes.read().await.len(), 3076);
    for route in [
        "app.test",
        "app.test/v2/projects",
        "app.test/v2/static",
        "app.test/learn",
        "app-1023.test/api",
    ] {
        assert_eq!(handle.resolve(route).await, Some(origin));
    }
}

#[cfg(test)]
#[tokio::test]
async fn fixture_registers_exact_ten_and_thousand_routes_with_the_same_tls_host() {
    let origin = "127.0.0.1:19000".parse().unwrap();
    for (mode, count) in [("10", 10), ("1000", 1000)] {
        let handle = kaien_proxy::ProxyHandle::new();
        handle
            .add_route(fixture_routes(mode).unwrap(), origin)
            .await;
        assert_eq!(handle.routes.read().await.len(), count);
        assert_eq!(handle.resolve("app.test").await, Some(origin));
        assert_eq!(
            handle.resolve(&format!("app-{}.test", count - 1)).await,
            Some(origin)
        );
        assert_eq!(handle.resolve(&format!("app-{count}.test")).await, None);
    }
}
