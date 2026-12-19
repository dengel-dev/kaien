//! One web app or an API and worker pair. No host ports,
//! binds, production variables, shell commands or caller-controlled URLs.
use super::*;
use bollard::{
    models::{ContainerCreateBody, HostConfig, HostConfigLogConfig, NetworkCreateRequest},
    query_parameters::{CreateContainerOptionsBuilder, RemoveContainerOptionsBuilder},
    Docker,
};
use std::net::Ipv4Addr;

fn name(id: Uuid) -> String {
    format!("kaien-preview-{id}")
}
const LABEL: &str = "kaien.preview";

pub(super) async fn start(d: &Docker, p: &Item, env: &[String]) -> Result<()> {
    let net = name(p.id);
    let labels = std::collections::HashMap::from([(LABEL.to_string(), p.id.to_string())]);
    let image = d.inspect_image(&p.image_digest).await?;
    ensure!(
        image
            .config
            .and_then(|c| c.volumes)
            .is_none_or(|v| v.is_empty()),
        "Preview volumes are not supported"
    );
    d.create_network(NetworkCreateRequest {
        name: net.clone(),
        driver: Some("bridge".into()),
        internal: Some(true),
        labels: Some(labels.clone()),
        ..Default::default()
    })
    .await?;
    for &role in if p.web_port.is_some() {
        &["web"][..]
    } else {
        &["worker", "api"][..]
    } {
        let options = CreateContainerOptionsBuilder::default()
            .name(&format!("{net}-{role}"))
            .build();
        let body = ContainerCreateBody {
            image: Some(p.image_digest.clone()),
            user: Some("65534:65534".into()),
            labels: Some(labels.clone()),
            env: Some(if let Some(port) = p.web_port {
                let mut vars = vec![format!("PORT={port}"), "HOST=0.0.0.0".into()];
                vars.extend_from_slice(env);
                vars
            } else {
                vec![
                    format!("KAIEN_ROLE={role}"),
                    format!("KAIEN_WORKER=http://{net}-worker:8081"),
                ]
            }),
            host_config: Some(HostConfig {
                network_mode: Some(net.clone()),
                memory: Some(if p.routing.is_some() {
                    536870912
                } else {
                    134217728
                }),
                memory_swap: Some(if p.routing.is_some() {
                    536870912
                } else {
                    134217728
                }),
                nano_cpus: Some(500_000_000),
                pids_limit: Some(64),
                readonly_rootfs: Some(true),
                cap_drop: Some(vec!["ALL".into()]),
                security_opt: Some(vec!["no-new-privileges".into()]),
                log_config: Some(HostConfigLogConfig {
                    typ: Some("none".into()),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        let c = d.create_container(Some(options), body).await?;
        d.start_container(&c.id, None).await?;
    }
    Ok(())
}

fn absent(e: &bollard::errors::Error) -> bool {
    matches!(
        e,
        bollard::errors::Error::DockerResponseServerError {
            status_code: 404,
            ..
        }
    )
}

pub(super) async fn cleanup(d: &Docker, p: &Item) -> Result<()> {
    let net = name(p.id);
    for &role in if p.web_port.is_some() {
        &["web"][..]
    } else {
        &["api", "worker"][..]
    } {
        match d.inspect_container(&format!("{net}-{role}"), None).await {
            Ok(c) => {
                ensure!(
                    c.config
                        .and_then(|cfg| cfg.labels)
                        .and_then(|l| l.get(LABEL).cloned())
                        == Some(p.id.to_string()),
                    "Unowned container"
                );
                let opt = RemoveContainerOptionsBuilder::default()
                    .force(true)
                    .v(true)
                    .build();
                d.remove_container(&c.id.context("Missing container")?, Some(opt))
                    .await?;
            }
            Err(e) if absent(&e) => (),
            Err(e) => return Err(e.into()),
        }
    }
    match d.inspect_network(&net, None).await {
        Ok(n) => {
            ensure!(
                n.labels.and_then(|l| l.get(LABEL).cloned()) == Some(p.id.to_string()),
                "Unowned network"
            );
            d.remove_network(&n.id.context("Missing network")?).await?;
        }
        Err(e) if absent(&e) => (),
        Err(e) => return Err(e.into()),
    }
    let tag = format!("kaien-preview:{}", p.id);
    match d.inspect_image(&tag).await {
        Ok(image) => {
            ensure!(
                p.image_digest.is_empty() || image.id.as_deref() == Some(&p.image_digest),
                "Replaced preview image"
            );
            d.remove_image(
                &tag,
                None::<bollard::query_parameters::RemoveImageOptions>,
                None,
            )
            .await?;
        }
        Err(e) if absent(&e) => (),
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

pub(super) async fn address(d: &Docker, p: &Item, role: &str) -> Result<Ipv4Addr> {
    let net = name(p.id);
    let c = d.inspect_container(&format!("{net}-{role}"), None).await?;
    ensure!(
        c.state.and_then(|s| s.running) == Some(true)
            && c.image.as_deref() == Some(&p.image_digest)
            && c.config
                .and_then(|cfg| cfg.labels)
                .and_then(|l| l.get(LABEL).cloned())
                == Some(p.id.to_string()),
        "Wrong container identity"
    );
    let networks = c
        .network_settings
        .and_then(|n| n.networks)
        .context("Network missing")?;
    ensure!(networks.len() == 1, "Unexpected network");
    let ip: Ipv4Addr = networks
        .get(&net)
        .and_then(|e| e.ip_address.as_deref())
        .context("Missing endpoint")?
        .parse()?;
    ensure!(ip.is_private(), "Expected private address");
    Ok(ip)
}

async fn get(url: String) -> Result<Option<Value>> {
    let mut res = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()?
        .get(url)
        .send()
        .await?;
    if res.status() != 200 {
        return Ok(None);
    }
    let mut data = Vec::new();
    while let Some(c) = res.chunk().await? {
        ensure!(data.len() + c.len() <= 4096, "Response too large");
        data.extend_from_slice(&c);
    }
    Ok(serde_json::from_slice(&data).ok())
}

pub(super) async fn sample(d: &Docker, p: &Item) -> Result<Value> {
    if let Some(port) = p.web_port {
        let ip = address(d, p, "web").await?;
        let response = web::client()?
            .get(format!("http://{ip}:{port}/"))
            .send()
            .await?;
        ensure!(response.status() == 200, "Web root not ready");
        return Ok(json!({"revision":p.commit,"web":true}));
    }
    let api = address(d, p, "api").await?;
    let result = get(format!("http://{api}:8080{}", p.contract.route))
        .await?
        .context("Bad response")?;
    ensure!(result["revision"] == p.commit, "Unexpected version");
    // Never serve repository-controlled markup or arbitrary fields on the admin origin.
    Ok(json!({"revision":p.commit}))
}

fn verdict(result: Result<Option<Value>>, commit: &str, job: Option<&str>) -> Verdict {
    match result {
        Ok(Some(v))
            if v["revision"] == commit
                && job.is_none_or(|id| v["job"] == id && v["processed"] == true) =>
        {
            Verdict::Passed
        }
        Ok(_) => Verdict::Failed,
        Err(_) => Verdict::Inconclusive,
    }
}

pub(super) async fn check(d: &Docker, p: &Item) -> (Checks, Option<String>) {
    let mut checks = Checks::default();
    let (Ok(api), Ok(worker)) = tokio::join!(address(d, p, "api"), address(d, p, "worker")) else {
        return (checks, None);
    };
    checks.runtime = Verdict::Passed;
    checks.route = verdict(
        get(format!("http://{api}:8080{}", p.contract.route)).await,
        &p.commit,
        None,
    );
    let id = Uuid::new_v4().simple().to_string();
    let submit = get(format!("http://{api}:8080{}/{}", p.contract.jobs, id)).await;
    checks.worker = verdict(submit, &p.commit, Some(&id));
    if checks.worker == Verdict::Passed {
        checks.worker = verdict(
            get(format!("http://{worker}:8081/result/{id}")).await,
            &p.commit,
            Some(&id),
        );
    }
    let job = (checks.worker == Verdict::Passed).then_some(id);
    (checks, job)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn worker_check_requires_fresh_challenge_and_exact_revision() {
        let job = Some("challenge");
        let check = |v| verdict(Ok(Some(v)), "commit", job);
        assert_eq!(
            check(json!({"processed":true,"job":"challenge","revision":"commit"})),
            Verdict::Passed
        );
        for v in [
            json!({"processed":false,"job":"challenge","revision":"commit"}),
            json!({"processed":true,"job":"old","revision":"commit"}),
            json!({"processed":true,"job":"challenge","revision":"wrong"}),
            json!({"revision":"commit"}),
        ] {
            assert_eq!(check(v), Verdict::Failed);
        }
        assert_eq!(
            verdict(Err(anyhow!("offline")), "commit", job),
            Verdict::Inconclusive
        );
    }
}
