use super::*;
use crate::handlers::fleet_overview::build_overview;
use crate::test_support::TestHarness;
use kaien_config::fleet_metrics::HostMetrics;
use kaien_state::fleet::{FleetSample, FleetStatus};
use serde_json::json;

fn request() -> Request {
    serde_json::from_value(json!({
        "app":{"name":"demo","domain":"one.test,two.test","image":"nginx","tag":"alpine","port":80},
        "currency":"EUR",
        "demand":{"cpu_percent":10,"memory_mb":512,"disk_gb":4,"region":"de","architecture":"amd64"},
        "offers":[{"id":"local","region":"DE","base":690,"extra":0,"traffic":0}]
    })).unwrap()
}

fn observed() -> FleetStatus {
    let now = Utc::now();
    FleetStatus {
        server_id: "local".into(),
        last_attempt_at: now,
        last_contact_at: Some(now),
        version: None,
        identity: FleetIdentity::Local,
        key_id: None,
        sample: Some(FleetSample {
            observed_at: now,
            key_id: None,
            metrics: HostMetrics {
                architecture: Some("amd64".into()),
                cpu_percent: Some(12.0),
                disk_used_gb: Some(11.0),
                disk_total_gb: Some(50.0),
                memory_used_mb: Some(1024),
                memory_total_mb: Some(2048),
                container_count: Some(0),
            },
        }),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_and_stale_capacity_never_win() {
    let h = TestHarness::new();
    let mut req = request();
    assert!(compare(&h.state, &req).unwrap().recommended.is_none());
    let mut status = observed();
    h.state.db.save_fleet_status(&status).unwrap();
    let plan = compare(&h.state, &req).unwrap();
    assert_eq!(plan.recommended.as_deref(), Some("local"), "{plan:?}");
    assert_eq!(plan.hosts[0].cost.total, Some(690));
    req.offers[0].traffic = None;
    let unknown = compare(&h.state, &req).unwrap();
    assert!(unknown.incomplete && unknown.recommended.is_none());
    req.offers[0].traffic = Some(0);
    status.last_attempt_at += chrono::Duration::milliseconds(1);
    status.last_contact_at = None;
    h.state.db.save_fleet_status(&status).unwrap();
    assert_eq!(compare(&h.state, &req).unwrap().recommended, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn eligibility_is_checked_before_cost() {
    let h = TestHarness::new();
    h.state.db.save_fleet_status(&observed()).unwrap();
    let now = Utc::now();
    let mut host = build_overview(&h.state, now).unwrap().hosts.remove(0);
    let req = request();
    let check = |host: &FleetHost| fit(host, &req.demand, req.offers.first());
    assert_eq!(check(&host), Ok(()));
    host.app_counts.configured_memory_mb = 1450;
    assert!(check(&host).unwrap_err().contains("memory"));
    host.app_counts.configured_memory_mb = 0;
    host.maintenance = true;
    assert!(check(&host).is_err());
    host.maintenance = false;
    host.identity = FleetIdentity::Legacy;
    assert!(check(&host).is_err());
    host.identity = FleetIdentity::Local;
    host.sample_stale = true;
    assert!(check(&host).is_err());
    host.sample_stale = false;
    host.status = ServerStatus::Unknown;
    assert!(check(&host).is_err());
    host.status = ServerStatus::Online { latency_ms: 0 };
    let mut demand = req.demand;
    demand.cpu_percent = 79;
    assert!(fit(&host, &demand, req.offers.first())
        .unwrap_err()
        .contains("CPU"));
    demand.cpu_percent = 5;
    demand.disk_gb = 35;
    assert!(fit(&host, &demand, req.offers.first())
        .unwrap_err()
        .contains("disk"));
    demand.disk_gb = 1;
    demand.architecture = "arm64".into();
    assert!(fit(&host, &demand, req.offers.first()).is_err());
    demand.architecture = "amd64".into();
    demand.region = "us".into();
    assert!(fit(&host, &demand, req.offers.first()).is_err());
    demand.region.clear();
    host.sample.as_mut().unwrap().metrics.memory_used_mb = None;
    assert!(fit(&host, &demand, None).is_err());
}

#[test]
fn ranking_is_stable_and_discloses_partial_coverage() {
    let node = |id: &str, added, reason| Choice {
        id: id.to_owned(),
        name: id.to_owned(),
        reason,
        cost: cost::Cost { added, total: None },
        warning: None,
        pin: None,
        endpoint: None,
    };
    let mut hosts = vec![
        node("z", Some(160), None),
        node("a", Some(160), None),
        node("c", Some(0), Some("RAM")),
        node("b", None, None),
    ];
    let plan = rank(hosts.split_off(0));
    assert_eq!(plan.recommended.as_deref(), Some("a"));
    assert!(plan.tied && plan.incomplete);
    assert_eq!(
        rank(vec![node("c", Some(0), Some("RAM"))]).recommended,
        None
    );
}
