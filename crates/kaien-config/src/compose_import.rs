//! Strict import of stateless, already built Compose services.
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use serde_yaml::Value;
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebService {
    pub image: String,
    pub port: u16,
    pub environment: Vec<String>,
    pub peers: BTreeMap<String, Peer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peer {
    pub image: String,
    pub port: u16,
    pub environment: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    services: BTreeMap<String, Service>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Service {
    image: Value,
    expose: Vec<Value>,
    #[serde(default)]
    environment: Vec<Value>,
}

fn identifier(s: &str) -> bool {
    let mut bytes = s.bytes();
    bytes
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        && bytes.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

fn service_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && s.as_bytes()[0].is_ascii_lowercase()
        && s.as_bytes()[s.len() - 1].is_ascii_alphanumeric()
        && s.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

fn port(value: &Value) -> Option<u16> {
    let n = match value {
        Value::Number(n) => u16::try_from(n.as_u64()?).ok()?,
        Value::String(s) => {
            let digits = s.strip_suffix("/tcp").unwrap_or(s);
            if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            digits.parse::<u16>().ok()?
        }
        _ => return None,
    };
    (n != 0).then_some(n)
}

/// Import a stack with one explicitly selected public service. Errors never include input.
pub fn parse(text: &str, service: &str) -> Result<WebService> {
    ensure!(service_name(service), "Invalid service name");
    ensure!(text.len() <= 32768, "Compose input exceeds size limit");
    // Disallow YAML features that can change interpretation or expand input.
    // Conservative rejection also applies inside quoted scalars and comments.
    ensure!(
        !text.bytes().any(|c| b"&*!%".contains(&c)) && !text.contains("<<"),
        "Unsupported YAML feature"
    );
    let mut depth = 0usize;
    for line in text.lines() {
        ensure!(
            line.bytes().take_while(|c| *c == b' ').count() <= 32,
            "Compose nesting exceeds limit"
        );
        for c in line.bytes() {
            match c {
                b'[' | b'{' => {
                    depth += 1;
                    ensure!(depth <= 8, "Compose nesting exceeds limit");
                }
                b']' | b'}' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
    }
    // from_str rejects multiple documents and duplicate struct fields.
    let value: Value = serde_yaml::from_str(text)
        .map_err(|_| anyhow::anyhow!("Invalid or unsupported Compose document"))?;
    let doc: Document = serde_yaml::from_value(value)
        .map_err(|_| anyhow::anyhow!("Invalid or unsupported Compose document"))?;
    ensure!(
        (1..=8).contains(&doc.services.len()),
        "One to eight services are required"
    );
    ensure!(
        doc.services.contains_key(service),
        "Selected service not found"
    );
    let mut total_keys = 0usize;
    let mut peers = BTreeMap::new();
    for (name, spec) in doc.services {
        ensure!(service_name(&name), "Invalid service name");
        let image = spec
            .image
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Invalid image"))?;
        ensure!(
            image != "."
                && crate::score::valid_image(image)
                && !image.strip_prefix("sha256:").is_some_and(|s| s.len() == 64),
            "Invalid image"
        );
        ensure!(
            spec.expose.len() == 1,
            "Exactly one exposed port is required"
        );
        let port =
            port(&spec.expose[0]).ok_or_else(|| anyhow::anyhow!("Invalid exposed TCP port"))?;
        total_keys += spec.environment.len();
        ensure!(total_keys <= 64, "Too many environment names");
        let mut seen = HashSet::new();
        let mut environment = Vec::new();
        for value in &spec.environment {
            let key = value
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("Invalid environment name"))?;
            ensure!(
                identifier(key) && seen.insert(key),
                "Invalid or duplicate environment name"
            );
            environment.push(key.to_owned());
        }
        peers.insert(
            name,
            Peer {
                image: image.to_owned(),
                port,
                environment,
            },
        );
    }
    let public = peers
        .remove(service)
        .ok_or_else(|| anyhow::anyhow!("Selected service not found"))?;
    Ok(WebService {
        image: public.image,
        port: public.port,
        environment: public.environment,
        peers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_stateless_service() {
        let result = parse("services: {foo: {image: 'nginx:alpine', expose: [80], environment: [MODE, API_TOKEN]}}", "foo").unwrap();
        assert_eq!(
            result,
            WebService {
                image: "nginx:alpine".into(),
                port: 80,
                environment: vec!["MODE".into(), "API_TOKEN".into()],
                peers: BTreeMap::new(),
            }
        );
        assert_eq!(
            parse(
                "services: {foo: {image: 'nginx:alpine', expose: ['8080/tcp']}}",
                "foo"
            )
            .unwrap()
            .port,
            8080
        );
    }

    #[test]
    fn imports_peers_without_mixing_environment() {
        let stack = "services: {web: {image: 'nginx:alpine', expose: [80], environment: [WEB]}, api: {image: 'api:v1', expose: ['9000/tcp'], environment: [API, SHARED]}}";
        let result = parse(stack, "web").unwrap();
        assert_eq!(result.environment, vec!["WEB"]);
        assert_eq!(
            result.peers["api"],
            Peer {
                image: "api:v1".into(),
                port: 9000,
                environment: vec!["API".into(), "SHARED".into()],
            }
        );
        let result = parse(stack, "api").unwrap();
        assert_eq!(result.port, 9000);
        assert_eq!(result.peers["web"].port, 80);
    }

    #[test]
    fn validates_every_peer_and_stack_limits() {
        for peer in [
            "{image: 'api:v1', expose: [80], volumes: ['/tmp:/data']}",
            "{image: 'api:v1', expose: ['80/udp']}",
            "{image: 'api:v1'}",
            "{image: 'api:v1', expose: [80], environment: [A, A]}",
            "{image: 'api:v1', expose: [80], networks: {default: {aliases: [web]}}}",
        ] {
            let stack =
                format!("services: {{web: {{image: 'nginx:alpine', expose: [80]}}, api: {peer}}}");
            assert!(parse(&stack, "web").is_err());
        }
        let services = (0..9)
            .map(|i| format!("svc{i}: {{image: 'api:v1', expose: [80]}}"))
            .collect::<Vec<_>>()
            .join(", ");
        assert!(parse(&format!("services: {{{services}}}"), "svc0").is_err());
        let keys = (0..33)
            .map(|i| format!("KEY{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let stack = format!("services: {{web: {{image: 'api:v1', expose: [80], environment: [{keys}]}}, api: {{image: 'api:v1', expose: [80], environment: [{keys}]}}}}");
        assert!(parse(&stack, "web").is_err());
    }

    #[test]
    fn rejects_unsafe_or_ambiguous_documents() {
        for extra in [
            "ports: ['80:80']",
            "volumes: ['/tmp:/data']",
            "command: sh",
            "network_mode: host",
            "privileged: true",
            "build: .",
            "environment: [TOKEN=secret]",
            "environment: ['${TOKEN}']",
            "environment: {TOKEN: secret}",
            "environment: [A, A]",
            "env_file: /tmp/other",
            "networks: [default]",
            "devices: [/dev/kvm]",
            "cap_add: [SYS_ADMIN]",
            "pid: host",
            "secrets: [other]",
            "restart: always",
            "volumes: [data:/var/data]",
            "healthcheck: {test: [CMD, sh]}",
            "deploy: {replicas: 2}",
            "image: 'other:tag'",
            "extra: true",
            "environment: [!tag A]",
            "environment: [&x A, *x]",
        ] {
            let text = format!(
                "services:\n  foo:\n    image: nginx:alpine\n    expose: [80]\n    {extra}\n"
            );
            let err = parse(&text, "foo").unwrap_err().to_string();
            assert!(!err.contains("secret"));
        }
        for text in [
            "services: {foo: {image: '.', expose: [80]}}",
            "services: {foo: {image: 'nginx:alpine', expose: ['80/udp']}}",
            "services: {foo: {image: 'nginx:alpine', expose: [0]}}",
            "services: {foo: {image: 'nginx:alpine', expose: [80, 81]}}",
            "services: {foo: {image: 'nginx:alpine', expose: [80]}}\n---\n{}",
            "services: {foo: {image: 'nginx:alpine', expose: [80]}, foo: {image: 'nginx:alpine', expose: [80]}}",
            "services: {foo: {<<: {}, image: 'nginx:alpine', expose: [80]}}",
        ] {
            assert!(parse(text, "foo").is_err());
        }
        let stack = "services: {web: {image: 'nginx:alpine', expose: [80]}, worker: {image: 'nginx:alpine', expose: [80]}}";
        let imported = parse(stack, "web").unwrap();
        assert_eq!(imported.peers.len(), 1);
        assert_eq!(imported.peers["worker"].port, 80);
        assert!(parse(
            "services: {web: {image: 'nginx:alpine', expose: [80]}}",
            "missing"
        )
        .is_err());
        assert!(parse(&" ".repeat(32769), "foo").is_err());
        assert!(parse(&"[".repeat(100), "foo").is_err());
        assert!(parse(
            "services: {foo: {image: 'nginx:alpine', expose: [80]}}",
            "Foo"
        )
        .is_err());
    }
}
