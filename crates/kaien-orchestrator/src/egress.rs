//! Egress observation.
//!
//! # Why this exists
//!
//! For a deployment receipt, "built from commit X" answers *what* was deployed.
//! For hosted agents the more interesting question is *what it then talked to* —
//! which third-party APIs a workload reached, and when. kaien owns the Docker
//! network the workloads sit on, which makes it the only component positioned to
//! answer that.
//!
//! # What this is, and is not
//!
//! This is **observation, not enforcement**. Containers are pointed at a logging
//! forward proxy through the conventional `HTTP_PROXY` / `HTTPS_PROXY`
//! variables, and what they resolve through it is recorded.
//!
//! Those variables are a convention that a cooperating client honours. A
//! workload that ignores them, or that speaks a non-HTTP protocol, reaches the
//! network directly and is not recorded. So the log is evidence of what a
//! well-behaved workload did — useful for an audit trail, and **not** a control
//! that resists a workload trying to evade it.
//!
//! Making it a control means blocking direct egress at the firewall so the proxy
//! cannot be bypassed. That is deliberately not done here: a wrong rule takes
//! every hosted application offline at once, and it should be a decision taken
//! with someone watching rather than a default that arrives with an upgrade.
//!
//! Off unless `egress_observation` is enabled in the config.

use kaien_state::models::KaienConfig;

/// Proxy variables injected into managed containers when observation is on.
///
/// Both cases are set: the convention is inconsistently capitalised across
/// runtimes, and honouring only one silently misses whichever a workload reads.
/// `NO_PROXY` keeps container-to-container traffic off the proxy — an app
/// calling its own database through an egress log would be noise, and would
/// route internal traffic through a single point of failure.
pub fn proxy_env(config: &KaienConfig) -> Vec<String> {
    let Some(endpoint) = observation_endpoint(config) else {
        return Vec::new();
    };

    let no_proxy = "localhost,127.0.0.1,::1,.kaien,.local";
    vec![
        format!("HTTP_PROXY={endpoint}"),
        format!("http_proxy={endpoint}"),
        format!("HTTPS_PROXY={endpoint}"),
        format!("https_proxy={endpoint}"),
        format!("NO_PROXY={no_proxy}"),
        format!("no_proxy={no_proxy}"),
    ]
}

/// The configured observation proxy, if observation is enabled.
pub fn observation_endpoint(config: &KaienConfig) -> Option<String> {
    if !config.egress_observation {
        return None;
    }
    Some(
        config
            .egress_proxy_url
            .clone()
            .unwrap_or_else(|| "http://kaien-egress:3128".to_string()),
    )
}

/// Merge proxy variables into an application's environment.
///
/// The application's own values win. An app that deliberately sets `HTTP_PROXY`
/// has a reason, and silently overriding it would break it in a way that is
/// tedious to diagnose — the cost of that is worse than a gap in the log.
pub fn with_proxy_env(app_env: Option<Vec<String>>, config: &KaienConfig) -> Option<Vec<String>> {
    let proxy = proxy_env(config);
    if proxy.is_empty() {
        return app_env;
    }

    let mut env = app_env.unwrap_or_default();
    let already_set: Vec<String> = env
        .iter()
        .filter_map(|e| e.split('=').next().map(|k| k.to_ascii_lowercase()))
        .collect();

    for var in proxy {
        let key = var.split('=').next().unwrap_or("").to_ascii_lowercase();
        if !already_set.contains(&key) {
            env.push(var);
        }
    }
    Some(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(enabled: bool) -> KaienConfig {
        KaienConfig {
            egress_observation: enabled,
            ..Default::default()
        }
    }

    #[test]
    fn observation_is_off_by_default() {
        // An upgrade must not start routing every application's traffic through
        // a proxy that was not there yesterday.
        assert!(!KaienConfig::default().egress_observation);
        assert!(proxy_env(&KaienConfig::default()).is_empty());
        assert_eq!(observation_endpoint(&KaienConfig::default()), None);
    }

    #[test]
    fn disabled_observation_leaves_the_environment_untouched() {
        let app_env = Some(vec!["DATABASE_URL=postgres://db".to_string()]);
        assert_eq!(with_proxy_env(app_env.clone(), &config(false)), app_env);
        assert_eq!(with_proxy_env(None, &config(false)), None);
    }

    #[test]
    fn enabled_observation_injects_both_capitalisations() {
        let env = with_proxy_env(None, &config(true)).expect("env");
        for expected in ["HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy"] {
            assert!(
                env.iter().any(|e| e.starts_with(&format!("{expected}="))),
                "{expected} must be set; runtimes disagree about the case"
            );
        }
    }

    #[test]
    fn internal_traffic_bypasses_the_proxy() {
        let env = with_proxy_env(None, &config(true)).expect("env");
        let no_proxy = env
            .iter()
            .find(|e| e.starts_with("NO_PROXY="))
            .expect("NO_PROXY must be set");

        // An app calling its own database must not be routed through, or the
        // proxy becomes a single point of failure for internal traffic.
        for internal in ["localhost", "127.0.0.1", ".kaien"] {
            assert!(no_proxy.contains(internal), "{internal} must bypass");
        }
    }

    #[test]
    fn an_apps_own_proxy_setting_wins() {
        let app_env = Some(vec![
            "HTTP_PROXY=http://corporate-proxy:8080".to_string(),
            "DATABASE_URL=postgres://db".to_string(),
        ]);
        let env = with_proxy_env(app_env, &config(true)).expect("env");

        assert!(
            env.iter()
                .any(|e| e == "HTTP_PROXY=http://corporate-proxy:8080"),
            "an explicit setting must not be overridden"
        );
        assert_eq!(
            env.iter().filter(|e| e.starts_with("HTTP_PROXY=")).count(),
            1,
            "and must not be duplicated"
        );
        // The app's other variables survive.
        assert!(env.iter().any(|e| e == "DATABASE_URL=postgres://db"));
    }

    #[test]
    fn a_custom_endpoint_is_honoured() {
        let mut c = config(true);
        c.egress_proxy_url = Some("http://observer.internal:8888".into());
        assert_eq!(
            observation_endpoint(&c),
            Some("http://observer.internal:8888".to_string())
        );
    }
}
