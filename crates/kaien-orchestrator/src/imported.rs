//! Reviewed Compose imports use a separate bridge for every deployment.
//! Only the selected service (always index zero) is a proxy target.
use crate::containers::{
    local_host_config, resolve_container_addr, stop_containers, wait_for_listener_at,
};
use anyhow::{ensure, Context, Result};
use bollard::{
    models::{ContainerCreateBody, EndpointSettings, NetworkCreateRequest, NetworkingConfig},
    query_parameters::CreateContainerOptionsBuilder,
    Docker,
};
use kaien_state::{
    fleet::is_digest,
    models::{App, KaienConfig},
};
use serde_json::Value;
use std::{collections::HashMap, time::Duration};
use uuid::Uuid;

pub(super) const PREFIX: &str = "project:compose-import:";
const OWNER: &str = "kaien.import.app";
const RELEASE: &str = "kaien.import.release";

fn environment(keys: &Value, inputs: &[String]) -> Result<Vec<String>> {
    keys.as_array()
        .context("Missing service environment names")?
        .iter()
        .map(|k| {
            let key = k.as_str().context("Invalid service variable")?;
            inputs
                .iter()
                .find(|pair| pair.split_once('=').is_some_and(|(name, _)| name == key))
                .cloned()
                .with_context(|| format!("Missing declared input {key}"))
        })
        .collect()
}

pub(super) fn group(source: &str) -> Result<Option<Value>> {
    let Some(json) = source.strip_prefix(PREFIX) else {
        return Ok(None);
    };
    let identity: Value = serde_json::from_str(json)?;
    if identity["compose"]["peers"].as_object().is_some() {
        Ok(Some(identity))
    } else {
        Ok(None)
    }
}

pub(super) async fn owned_bridge(docker: &Docker, id: &str) -> Result<Option<String>> {
    let info = match docker
        .inspect_container(
            id,
            None::<bollard::query_parameters::InspectContainerOptions>,
        )
        .await
    {
        Ok(data) => data,
        Err(bollard::errors::Error::DockerResponseServerError {
            status_code: 404, ..
        }) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let Some(labels) = info.config.and_then(|c| c.labels) else {
        return Ok(None);
    };
    let Some(release) = labels.get(RELEASE) else {
        return Ok(None);
    };
    // Image labels alone do not establish controller ownership.
    let Ok(operation) = Uuid::parse_str(release) else {
        return Ok(None);
    };
    let network = format!("kaien-import-{operation}");
    let Some(endpoint) = info
        .network_settings
        .and_then(|s| s.networks)
        .and_then(|mut n| n.remove(&network))
    else {
        return Ok(None);
    };
    let id = endpoint
        .network_id
        .filter(|id| !id.is_empty())
        .context("Missing bridge identity")?;
    let net = docker
        .inspect_network(
            &id,
            None::<bollard::query_parameters::InspectNetworkOptions>,
        )
        .await?;
    ensure!(
        net.name.as_ref() == Some(&network)
            && net.labels.is_some_and(|l| l.get(RELEASE) == Some(release)
                && l.contains_key(OWNER)
                && l.get(OWNER) == labels.get(OWNER)),
        "Refusing to remove unrelated network"
    );
    Ok(Some(id))
}

pub(super) async fn remove_bridge(docker: &Docker, id: &str) -> Result<()> {
    match docker.remove_network(id).await {
        Ok(())
        | Err(bollard::errors::Error::DockerResponseServerError {
            status_code: 404, ..
        }) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

pub(super) struct Group<'a> {
    pub app: &'a App,
    pub docker: &'a Docker,
    pub config: &'a KaienConfig,
    pub operation: Uuid,
    pub variables: Vec<String>,
}

impl Group<'_> {
    async fn create(&self, name: &str, network: &str, image: &str, keys: &Value) -> Result<String> {
        let mut host = local_host_config(self.app, self.config)?;
        host.network_mode = Some(network.to_owned());
        let labels = HashMap::from([
            ("kaien.managed".into(), "true".into()),
            ("kaien.app".into(), self.app.id.to_string()),
            (OWNER.into(), self.app.id.to_string()),
            (RELEASE.into(), self.operation.to_string()),
            ("kaien.import.service".into(), name.to_owned()),
        ]);
        let body = ContainerCreateBody {
            image: Some(image.to_owned()),
            env: crate::egress::with_proxy_env(
                Some(environment(keys, &self.variables)?),
                self.config,
            ),
            labels: Some(labels),
            host_config: Some(host),
            networking_config: Some(NetworkingConfig {
                endpoints_config: Some(HashMap::from([(
                    network.to_owned(),
                    EndpointSettings {
                        aliases: Some(vec![name.to_owned()]),
                        ..Default::default()
                    },
                )])),
            }),
            ..Default::default()
        };
        let options = CreateContainerOptionsBuilder::default()
            .name(&format!("kaien-{}-{name}", self.operation))
            .build();
        Ok(self.docker.create_container(Some(options), body).await?.id)
    }

    pub async fn start(
        &self,
        identity: &mut Value,
        public_image: &str,
        pinned: bool,
    ) -> Result<Vec<String>> {
        ensure!(
            self.app.volumes.is_empty() && self.app.replicas == 1,
            "Expected a stateless local service group"
        );
        let spec = &mut identity["compose"];
        let public = spec["service"]
            .as_str()
            .context("Missing public service")?
            .to_owned();
        let mut members = vec![(
            public,
            public_image.to_owned(),
            spec["public_environment"].clone(),
        )];
        for (name, peer) in spec["peers"]
            .as_object_mut()
            .context("Missing private services")?
        {
            let image = if pinned {
                peer["digest"]
                    .as_str()
                    .filter(|s| is_digest(s))
                    .context("Missing rollback image ID")?
                    .to_owned()
            } else {
                let reference = peer["image"].as_str().context("Missing private image")?;
                let (repo, tag) = super::deploy::split_image_reference(reference);
                let image =
                    kaien_build::pull_image(None, None, &repo, &tag, self.docker, &mut |_| {})
                        .await
                        .with_context(|| format!("Cannot pull reviewed service {name}"))?;
                let digest = self
                    .docker
                    .inspect_image(&image)
                    .await?
                    .id
                    .filter(|s| is_digest(s))
                    .context("Missing private image ID")?;
                peer["digest"] = Value::String(digest.clone());
                digest
            };
            members.push((name.clone(), image, peer["environment"].clone()));
        }
        let network = format!("kaien-import-{}", self.operation);
        let bridge = self
            .docker
            .create_network(NetworkCreateRequest {
                name: network.clone(),
                driver: Some("bridge".into()),
                labels: Some(HashMap::from([
                    (OWNER.to_owned(), self.app.id.to_string()),
                    (RELEASE.to_owned(), self.operation.to_string()),
                ])),
                ..Default::default()
            })
            .await?;
        let mut ids = Vec::new();
        let attempt: Result<()> = async {
            for (name, image, keys) in &members {
                ids.push(
                    self.create(name, &network, image, keys)
                        .await
                        .with_context(|| format!("Cannot create service {name}"))?,
                );
            }
            // Install all DNS aliases before processes start. Start the public
            // process last so it can resolve already-started dependencies.
            for id in ids.iter().rev() {
                self.docker
                    .start_container(id, None::<bollard::query_parameters::StartContainerOptions>)
                    .await?;
            }
            Ok(())
        }
        .await;
        if let Err(e) = attempt {
            stop_containers(&ids, self.docker).await?;
            remove_bridge(self.docker, &bridge.id).await?;
            return Err(e);
        }
        Ok(ids)
    }
}

/// Safe to display to the operator. Names and ports are reviewed plan
/// fields. The source chain may contain private addresses and Docker errors.
#[derive(Debug)]
pub struct PrivateReadiness {
    pub service: String,
    pub port: u16,
}

impl std::fmt::Display for PrivateReadiness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Private service {} did not become ready on TCP port {}",
            self.service, self.port
        )
    }
}

/// A single deadline covers the group. Recheck all listeners and image IDs
/// together immediately before promotion, including after public HTTP probes.
pub(super) async fn ready(
    identity: &Value,
    ids: &[String],
    docker: &Docker,
    within: Duration,
) -> Result<()> {
    let peers = identity["compose"]["peers"]
        .as_object()
        .context("Missing services")?;
    ensure!(ids.len() == peers.len() + 1, "Incomplete Compose candidate");
    let checks = peers
        .iter()
        .zip(&ids[1..])
        .map(|((name, peer), id)| async move {
            let port = serde_json::from_value(peer["port"].clone())?;
            let digest = peer["digest"].as_str().context("Missing peer digest")?;
            async {
                let one = std::slice::from_ref(id);
                let addr = resolve_container_addr(one, port, docker).await?;
                wait_for_listener_at(addr, within).await?;
                super::deploy::inspect_runtime(docker, digest, one).await?;
                Ok::<(), anyhow::Error>(())
            }
            .await
            .with_context(|| PrivateReadiness {
                service: name.clone(),
                port,
            })?;
            Ok::<(), anyhow::Error>(())
        });
    futures_util::future::try_join_all(checks).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_explicitly_requested_inputs_are_visible() {
        let inputs = vec!["API_TOKEN=private=value".into(), "API=public".into()];
        assert_eq!(
            environment(&serde_json::json!(["API"]), &inputs).unwrap(),
            ["API=public"]
        );
        assert!(environment(&serde_json::json!(["MISSING"]), &inputs).is_err());
    }
}
