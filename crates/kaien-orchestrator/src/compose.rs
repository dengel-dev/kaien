//! Read-only inventory of all service containers in a Kaien Compose project.
use anyhow::{ensure, Context, Result};
use bollard::{query_parameters::ListContainersOptionsBuilder, Docker};
use kaien_state::{App, AppSource, ComposeContainer, ComposeObservation};
use std::collections::HashMap;
use uuid::Uuid;

pub(crate) fn one_off(labels: &HashMap<String, String>) -> bool {
    labels
        .get("com.docker.compose.oneoff")
        .is_some_and(|value| value.eq_ignore_ascii_case("true"))
}

/// The same inventory is used to sign deployments and to observe drift. Compose
/// `run` one-off containers are independent jobs and do not belong to the
/// desired service inventory. Stopped service containers are included, because
/// a successful init service may intentionally exit.
pub async fn observe(docker: &Docker, app_id: Uuid) -> Result<Vec<ComposeContainer>> {
    let project = format!("kaien-{app_id}");
    let options = ListContainersOptionsBuilder::default()
        .all(true)
        .filters(&HashMap::from([(
            "label".to_string(),
            vec![format!("com.docker.compose.project={project}")],
        )]))
        .build();
    let mut containers = Vec::new();
    for entry in docker.list_containers(Some(options)).await? {
        if entry.labels.as_ref().is_some_and(one_off) {
            continue;
        }
        let id = entry
            .id
            .context("Compose inventory omitted a container ID")?;
        let observed = docker
            .inspect_container(
                &id,
                None::<bollard::query_parameters::InspectContainerOptions>,
            )
            .await?;
        ensure!(
            observed.id.as_deref() == Some(&id),
            "Compose container identity changed during observation"
        );
        let labels = observed
            .config
            .and_then(|config| config.labels)
            .context("Missing Compose labels")?;
        ensure!(
            labels.get("com.docker.compose.project") == Some(&project),
            "Compose container project differs from inventory"
        );
        if one_off(&labels) {
            continue;
        }
        let service = labels
            .get("com.docker.compose.service")
            .filter(|name| {
                !name.is_empty()
                    && name.len() <= 255
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            })
            .context("Missing or invalid Compose service identity")?
            .clone();
        let image_digest = observed
            .image
            .filter(|image| kaien_state::fleet::is_digest(image))
            .context("Missing immutable Compose image ID")?;
        let config_hash = labels.get("com.docker.compose.config-hash").cloned();
        ensure!(
            config_hash
                .as_ref()
                .is_none_or(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())),
            "Invalid Compose config hash"
        );
        let state = observed.state.context("Missing Compose container state")?;
        let status = state
            .status
            .context("Missing Compose lifecycle state")?
            .to_string();
        ensure!(!status.is_empty(), "Missing Compose lifecycle state");
        let exit_code = if status == "exited" || status == "dead" {
            Some(state.exit_code.context("Missing Compose exit code")?)
        } else {
            None
        };
        containers.push(ComposeContainer {
            container_id: id,
            service,
            image_digest,
            config_hash,
            state: status,
            exit_code,
        });
    }
    containers.sort_by(|a, b| a.container_id.cmp(&b.container_id));
    ensure!(
        !containers
            .windows(2)
            .any(|entries| entries[0].container_id == entries[1].container_id),
        "Duplicate Compose container identity"
    );
    Ok(containers)
}

pub async fn baseline(docker: &Docker, app: &App, routed: &[String]) -> Result<ComposeObservation> {
    let AppSource::Compose {
        branch,
        compose_file,
        service_name,
        ..
    } = &app.source
    else {
        anyhow::bail!("Expected a Compose application");
    };
    let containers = observe(docker, app.id).await?;
    let route_container_id = routed
        .first()
        .context("No Compose route container")?
        .clone();
    ensure!(
        routed
            .iter()
            .all(|id| containers.iter().any(|entry| &entry.container_id == id)),
        "Compose route containers are missing from the observed project"
    );
    ensure!(
        containers
            .iter()
            .any(|entry| entry.container_id == route_container_id
                && entry.state == "running"
                && service_name
                    .as_ref()
                    .is_none_or(|name| name == &entry.service)),
        "Compose route container is not running the selected service"
    );
    Ok(ComposeObservation {
        branch: branch.clone(),
        compose_file: compose_file.clone(),
        service_name: service_name.clone(),
        port: app.port,
        route_container_id,
        containers,
    })
}
