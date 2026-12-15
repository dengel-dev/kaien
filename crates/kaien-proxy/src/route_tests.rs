use super::RouteSnapshot;
use std::collections::HashMap;
use std::net::SocketAddr;

// Reference behavior from 0.7.6-rc.1 for normalized route keys.
fn scan(routes: &HashMap<String, SocketAddr>, host: &str, path: &str) -> Option<SocketAddr> {
    if host.is_empty() {
        return None;
    }
    let mut best: Option<(usize, SocketAddr)> = None;
    for (key, addr) in routes {
        let Some((key_host, key_path)) = key.split_once('/') else {
            continue;
        };
        if key_host != host {
            continue;
        }
        let prefix = format!("/{}", key_path.trim_matches('/'));
        let matched = path == prefix
            || path
                .strip_prefix(&prefix)
                .is_some_and(|rest| rest.starts_with('/'));
        if matched && best.is_none_or(|(len, _)| prefix.len() > len) {
            best = Some((prefix.len(), *addr));
        }
    }
    best.map(|(_, addr)| addr)
        .or_else(|| routes.get(host).copied())
}

fn table(n: usize) -> HashMap<String, SocketAddr> {
    let mut routes = HashMap::new();
    for i in 0..n {
        routes.insert(
            format!("app-{i}.test"),
            SocketAddr::from(([127, 0, 0, 1], 8080)),
        );
    }
    routes
}

#[test]
fn matching_is_equivalent_for_nested_and_ambiguous_paths() {
    let mut routes = table(64);
    let deep = format!("/{}end", "p/".repeat(48));
    let long = format!("/media/{}", "a".repeat(8192));
    for (i, prefix) in [
        "",
        "/",
        "/media",
        "/media/a",
        "/media/a/one",
        "/media/a//b",
        "/media/%2F",
        "/media/ü",
        &deep,
        &long,
    ]
    .iter()
    .enumerate()
    {
        routes.insert(
            format!("images.test{prefix}"),
            SocketAddr::from(([127, 0, 0, 1], 8100 + i as u16)),
        );
        let snapshot = RouteSnapshot::default().updated(routes.clone());
        for host in ["images.test", "images.test.evil", "app-2.test", ""] {
            for path in [
                "",
                "/",
                "//",
                "//media",
                "/media",
                "/medias",
                "/media/",
                "/media//",
                "/media/a/one.png",
                "/media/a/one/x",
                "/media/a//b/2",
                "/media/%2F/1",
                "/media/ü/1",
                &deep,
                &long,
                &format!("{deep}/test"),
                &format!("/media{deep}"),
            ] {
                assert_eq!(
                    snapshot.resolve(host, path),
                    scan(&routes, host, path),
                    "{host}{path}"
                );
            }
        }
    }
}

// Run explicitly with --release. No timing assertion on shared CI runners.
#[test]
#[ignore = "manual route lookup microbenchmark"]
fn lookup_scaling() {
    use std::{hint::black_box, time::Instant};
    for n in [1, 10, 100, 1000, 10000] {
        let mut routes = table(n);
        routes.insert(
            "app-0.test/assets".into(),
            SocketAddr::from(([127, 0, 0, 1], 8888)),
        );
        let snapshot = RouteSnapshot::default().updated(routes.clone());
        for path in ["/", "/assets/photos/cover.webp"] {
            let host = "app-0.test";
            let expected = scan(&routes, host, path);
            assert_eq!(expected, snapshot.resolve(host, path));
            let mut timings = [Vec::new(), Vec::new()];
            for trial in 0..11 {
                for j in 0..2 {
                    let k = (j + trial) % 2;
                    let count = if k == 0 {
                        (500_000 / n).max(100)
                    } else {
                        50_000
                    };
                    let start = Instant::now();
                    for _ in 0..count {
                        let map = black_box(&routes);
                        let path = black_box(path);
                        black_box(if k == 0 {
                            scan(map, host, path)
                        } else {
                            black_box(&snapshot).resolve(host, path)
                        });
                    }
                    timings[k].push(start.elapsed().as_nanos() as f64 / count as f64);
                }
            }
            for times in &mut timings {
                times.sort_by(f64::total_cmp);
            }
            println!(
                "hosts={n} path={path} scan_ns={:.1} indexed_ns={:.1}",
                timings[0][5], timings[1][5]
            );
        }
    }
}
