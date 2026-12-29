//! Advisory placement of one image on customer-owned machines.
mod cost;
mod http;
pub(crate) use http::Reviews;
pub use http::{deploy, preview, Confirmation};
#[cfg(test)]
mod tests;

use super::{apps, fleet_overview::FleetHost};
use crate::AppState;
use chrono::Utc;
use cost::{Currency, Offer};
use kaien_state::{fleet::FleetIdentity, models::ServerStatus};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Image {
    name: String,
    domain: String,
    image: String,
    tag: String,
    port: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Demand {
    memory_mb: u32,
    disk_gb: u32,
    cpu_percent: u8,
    architecture: String,
    region: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    app: Image,
    demand: Demand,
    currency: Currency,
    offers: Vec<Offer>,
}

#[derive(Serialize, PartialEq, Debug)]
pub struct Choice {
    id: String,
    name: String,
    reason: Option<&'static str>,
    #[serde(flatten)]
    cost: cost::Cost,
    warning: Option<&'static str>,
    // Bind the review to the same endpoint and pin, without publishing either.
    #[serde(skip)]
    pin: Option<String>,
    #[serde(skip)]
    endpoint: Option<String>,
}

#[derive(Serialize, PartialEq, Debug)]
pub struct Comparison {
    hosts: Vec<Choice>,
    recommended: Option<String>,
    tied: bool,
    incomplete: bool,
}

fn fit(host: &FleetHost, demand: &Demand, offer: Option<&Offer>) -> Result<(), &'static str> {
    if host.maintenance {
        return Err("In maintenance");
    }
    if !matches!(
        (&host.identity, host.local),
        (FleetIdentity::Local, true) | (FleetIdentity::Verified, false)
    ) {
        return Err("Identity unverified or ambiguous");
    }
    if !matches!(host.status, ServerStatus::Online { .. }) {
        return Err("Host offline or unavailable");
    }
    let sample = host
        .sample
        .as_ref()
        .ok_or("Waiting for a capacity sample")?;
    if host.sample_stale
        || host.last_attempt_at != Some(sample.observed_at)
        || host.last_contact_at != Some(sample.observed_at)
    {
        return Err("Fresh observation required");
    }
    let metrics = &sample.metrics;
    metrics.validate().map_err(|_| "Invalid capacity sample")?;
    let arch = metrics
        .architecture
        .as_deref()
        .ok_or("Architecture unknown. Update the agent")?;
    if arch != demand.architecture {
        return Err("Different CPU architecture");
    }
    if !demand.region.is_empty()
        && !offer.is_some_and(|o| o.region.trim().eq_ignore_ascii_case(demand.region.trim()))
    {
        return Err("Region missing or different");
    }
    if metrics.container_count.is_none() {
        return Err("Container runtime not observed");
    }
    if host.app_counts.building + host.app_counts.deploying + host.app_counts.transitioning > 0 {
        return Err("A workload is changing on this server");
    }
    // Budget the greater of observed use and configured reservations. Counting
    // both would double-charge the resident portion of bounded applications.
    let (used, total) = metrics
        .memory_used_mb
        .zip(metrics.memory_total_mb)
        .ok_or("Missing memory metrics")?;
    let reserved = host.app_counts.configured_memory_mb.max(used);
    if reserved.saturating_add(u64::from(demand.memory_mb)) > total.saturating_mul(9) / 10 {
        return Err("Insufficient memory after reservations and 10% margin");
    }
    let (used, total) = metrics
        .disk_used_gb
        .zip(metrics.disk_total_gb)
        .ok_or("Missing disk metrics")?;
    if used + f64::from(demand.disk_gb) > total * 0.9 {
        return Err("Insufficient disk after 10% margin");
    }
    if metrics.cpu_percent.ok_or("Missing CPU metrics")? + f64::from(demand.cpu_percent) > 90.0 {
        return Err("Insufficient CPU after 10% margin");
    }
    Ok(())
}

fn rank(mut hosts: Vec<Choice>) -> Comparison {
    // Registration order and network arrival order must never break ties.
    hosts.sort_by(|a, b| {
        let key = |h: &Choice| (h.reason.is_some(), h.cost.added.is_none(), h.cost.added);
        key(a).cmp(&key(b)).then(a.id.cmp(&b.id))
    });
    let incomplete = hosts
        .iter()
        .any(|h| h.reason.is_none() && h.cost.added.is_none());
    let best = hosts
        .first()
        .filter(|h| h.reason.is_none() && h.cost.added.is_some());
    let recommended = best.map(|h| h.id.clone());
    let tied = best.is_some_and(|h| {
        hosts
            .get(1)
            .is_some_and(|b| b.reason.is_none() && b.cost.added == h.cost.added)
    });
    Comparison {
        hosts,
        recommended,
        tied,
        incomplete,
    }
}

fn compare(state: &AppState, req: &Request) -> Result<Comparison, &'static str> {
    compare_excluding(state, req, None)
}

fn compare_excluding(
    state: &AppState,
    req: &Request,
    skip: Option<uuid::Uuid>,
) -> Result<Comparison, &'static str> {
    let a = &req.app;
    let d = &req.demand;
    if !apps::valid_app_name(&a.name)
        || !apps::valid_domains(&a.domain)
        || a.domain.len() > 4096
        || a.port == 0
        || a.image.is_empty()
        || a.image.len() > 512
        || a.tag.is_empty()
        || a.tag.len() > 128
        || a.tag.starts_with(['-', '.'])
        || a.image
            .rsplit('/')
            .next()
            .is_none_or(|part| part.is_empty() || part.contains(':'))
        || a.image.starts_with('-')
        || a.image.contains('@')
        || !a
            .image
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.:/".contains(&c))
        || !a
            .tag
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    {
        return Err("Check the app name, hostnames, image, tag and port");
    }
    if d.memory_mb == 0
        || d.disk_gb == 0
        || !(1..=90).contains(&d.cpu_percent)
        || !matches!(d.architecture.as_str(), "amd64" | "arm64")
        || d.region.len() > 80
    {
        return Err("Invalid workload requirements");
    }
    if req.offers.len() > 512 {
        return Err("Compare at most 512 servers per review");
    }
    let mut offers = BTreeMap::new();
    for offer in &req.offers {
        if offer.region.len() > 80
            || offer.id.len() > 40
            || offers.insert(&offer.id, offer).is_some()
        {
            return Err("Check server regions and remove duplicate hosts");
        }
    }
    let overview = super::fleet_overview::overview_excluding(state, Utc::now(), skip)
        .map_err(|_| "Fleet unavailable")?;
    let mut hosts = Vec::new();
    for host in overview.hosts {
        let offer = offers.remove(&host.id);
        let reason = fit(&host, d, offer).err().or_else(|| {
            state
                .placements
                .waiting_for_sample(&host)
                .then_some("Waiting for a new sample after deployment")
        });
        let cost = offer.map(Offer::cost).transpose()?.unwrap_or_default();
        let warning = (host.app_counts.unbounded_apps > 0)
            .then_some("Existing apps without a memory cap can grow. Verify peak usage.");
        hosts.push(Choice {
            id: host.id,
            name: host.name,
            reason,
            cost,
            warning,
            pin: host.key_id,
            endpoint: host.agent_url,
        });
    }
    if !offers.is_empty() {
        return Err("Fleet membership changed. Reload the server list");
    }
    Ok(rank(hosts))
}
