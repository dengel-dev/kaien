//! Kaien's executable subset of Score v1b1 (score-spec/spec 0.4.1).
//! This module does no I/O. Never consult the host environment, load files or
//! put a manifest value or a raw YAML parser error into diagnostics.
use anyhow::{anyhow, bail, ensure, Context, Result};
use serde::Serialize;
use serde_yaml::{Mapping, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Contains resolved environment values. Do not derive Debug or Serialize.
/// Client previews must project variable names only.
#[derive(Clone)]
pub struct Workload {
    pub name: String,
    pub image: String,
    pub port: u16,
    pub health_path: Option<String>,
    pub variables: BTreeMap<String, String>,
    pub services: Vec<Binding>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Binding {
    pub name: String,
    pub kind: String,
    pub variable: String,
}

pub fn parse(yaml: &str) -> Result<Workload> {
    parse_with_env(yaml, &BTreeMap::new())
}

/// Validate the entire manifest before prompting for any secrets.
pub fn required_env(yaml: &str) -> Result<BTreeSet<String>> {
    Ok(read(yaml, None)?.1)
}

/// Return the only representation suitable for remote, read-only clients.
/// This validates the manifest without asking for or echoing any secret.
pub fn preview(yaml: &str) -> Result<serde_json::Value> {
    let (workload, required) = read(yaml, None)?;
    let variable_keys: BTreeSet<_> = workload
        .variables
        .keys()
        .chain(workload.services.iter().map(|service| &service.variable))
        .collect();
    Ok(serde_json::json!({
        "name":workload.name,
        "image":workload.image,
        "port":workload.port,
        "health_path":workload.health_path,
        "variable_keys":variable_keys,
        "required_env":required,
        "services":workload.services,
    }))
}

/// Resolve only values submitted specifically for this workload.
pub fn parse_with_env(yaml: &str, supplied: &BTreeMap<String, String>) -> Result<Workload> {
    let (workload, required) = read(yaml, Some(supplied))?;
    ensure!(
        supplied.keys().eq(required.iter()),
        "unexpected environment input, supply only required keys"
    );
    Ok(workload)
}

fn mapping<'a>(value: &'a Value, path: &str, fields: &[&str]) -> Result<&'a Mapping> {
    let Value::Mapping(map) = value else {
        bail!("{path} must be a mapping")
    };
    for key in map.keys() {
        let Value::String(name) = key else {
            bail!("{path} keys must be strings")
        };
        ensure!(
            fields.is_empty() || fields.contains(&name.as_str()),
            "unsupported field in {path}, allowed fields are {}",
            fields.join(", ")
        );
    }
    Ok(map)
}

fn required_field<'a>(map: &'a Mapping, field: &str) -> Result<&'a Value> {
    map.get(field)
        .with_context(|| format!("missing required Score field {field}"))
}

fn text<'a>(value: &'a Value, path: &str) -> Result<&'a str> {
    match value {
        Value::String(s) => Ok(s),
        _ => bail!("{path} must be a string, quote numbers and booleans"),
    }
}

fn label(value: &Value, path: &str) -> Result<String> {
    let s = text(value, path)?;
    ensure!(
        (2..=63).contains(&s.len()) && hostname_label(s),
        "{path} must be a 2-63 character lowercase DNS label"
    );
    Ok(s.into())
}

fn hostname_label(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

fn single<'a>(value: &'a Value, path: &str) -> Result<&'a Value> {
    let map = mapping(value, path, &[])?;
    ensure!(map.len() == 1, "{path} requires exactly one entry");
    let (key, value) = map.iter().next().context("missing entry")?;
    label(key, path)?;
    Ok(value)
}

fn port(value: &Value, path: &str) -> Result<u16> {
    let port = match value {
        Value::Number(number) => number.as_u64().and_then(|n| u16::try_from(n).ok()),
        _ => None,
    };
    port.filter(|n| *n != 0)
        .with_context(|| format!("{path} requires an integer from 1 to 65535"))
}

fn service_port(value: &Value) -> Result<u16> {
    let service = mapping(value, "service", &["ports"])?;
    let entry = single(required_field(service, "ports")?, "service.ports")?;
    let fields = mapping(
        entry,
        "service.ports entry",
        &["port", "targetPort", "protocol"],
    )?;
    if let Some(protocol) = fields.get("protocol") {
        ensure!(
            text(protocol, "protocol")? == "TCP",
            "Kaien supports only TCP for HTTP services"
        );
    }
    let external = port(required_field(fields, "port")?, "service port")?;
    let target = fields
        .get("targetPort")
        .map(|v| port(v, "targetPort"))
        .transpose()?
        .unwrap_or(external);
    ensure!(
        external == 80 || external == target,
        "only public HTTP port 80 can map to a different targetPort"
    );
    Ok(target)
}

fn readiness(value: &Value, target: u16) -> Result<String> {
    let probe = mapping(value, "readinessProbe", &["httpGet"])?;
    let http = mapping(
        required_field(probe, "httpGet")?,
        "readinessProbe.httpGet",
        &["path", "port", "scheme"],
    )?;
    ensure!(
        port(required_field(http, "port")?, "httpGet.port")? == target,
        "readinessProbe port must match the service targetPort"
    );
    if let Some(scheme) = http.get("scheme") {
        ensure!(
            text(scheme, "httpGet.scheme")? == "HTTP",
            "only HTTP readiness checks are supported"
        );
    }
    let path = text(required_field(http, "path")?, "httpGet.path")?;
    ensure!(
        path.starts_with('/')
            && !path.contains("//")
            && path.len() <= 512
            && path
                .split('/')
                .all(|segment| !matches!(segment, "." | ".."))
            && path
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"/-_.~".contains(&c)),
        "httpGet.path requires a local absolute path without query, fragment, or traversal"
    );
    Ok(path.into())
}

/// Accept the local build sentinel (`.`) or an explicit tag or sha256 digest.
pub fn valid_image(image: &str) -> bool {
    if image == "." {
        return true;
    }
    if image.starts_with("sha256:") {
        return false;
    }
    let repository = if let Some((repo, digest)) = image.split_once("@sha256:") {
        if digest.len() != 64
            || !digest
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        {
            return false;
        }
        repo
    } else if let Some((repo, tag)) = image.rsplit_once(':') {
        if tag.is_empty()
            || tag.len() > 128
            || tag.starts_with(['.', '-'])
            || !tag
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        {
            return false;
        }
        repo
    } else {
        return false;
    };
    if repository.len() > 255 {
        return false;
    }
    let path = if let Some((registry, rest)) = repository
        .split_once('/')
        .filter(|(r, _)| r.contains(['.', ':']) || *r == "localhost")
    {
        let host = if let Some((host, port)) = registry.split_once(':') {
            if !port.bytes().all(|c| c.is_ascii_digit())
                || !port.parse::<u16>().is_ok_and(|v| v > 0)
            {
                return false;
            }
            host
        } else {
            registry
        };
        if !host.split('.').all(|s| s.len() <= 63 && hostname_label(s)) {
            return false;
        }
        rest
    } else {
        repository
    };
    path.split('/')
        .all(|s| s.split(['.', '_']).all(hostname_label))
}

fn env_key(key: &str) -> Result<()> {
    ensure!(
        !key.is_empty()
            && key.len() <= 128
            && !key.as_bytes()[0].is_ascii_digit()
            && key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'),
        "environment names require letters, digits or underscores and cannot start with digits"
    );
    Ok(())
}

fn resources(value: Option<&Value>) -> Result<(Vec<Binding>, bool)> {
    let mut bindings = Vec::new();
    let mut environment = false;
    if let Some(map) = value {
        for (resource, entry) in mapping(map, "resources", &[])? {
            let name = label(resource, "resource name")?;
            let config = mapping(entry, "resource", &["type"])?;
            let kind = text(required_field(config, "type")?, "resource type")?;
            let variable = match kind {
                "postgres" => "DATABASE_URL",
                "valkey" => "REDIS_URL",
                "environment" if name == "env" => {
                    environment = true;
                    continue;
                }
                _ => bail!("use postgres, valkey or an env resource of type environment"),
            };
            ensure!(
                name != "env",
                "env is reserved for explicitly supplied environment values"
            );
            bindings.push(Binding {
                name,
                kind: kind.into(),
                variable: variable.into(),
            });
        }
    }
    bindings.sort_by(|a, b| a.variable.cmp(&b.variable));
    ensure!(
        !bindings.windows(2).any(|p| p[0].variable == p[1].variable),
        "only one resource per database type is supported"
    );
    Ok((bindings, environment))
}

fn expand(
    mut raw: &str,
    name: &str,
    environment: bool,
    required: &mut BTreeSet<String>,
    supplied: Option<&BTreeMap<String, String>>,
) -> Result<String> {
    let mut result = String::new();
    while let Some((prefix, rest)) = raw.split_once('$') {
        result.push_str(prefix);
        if let Some(literal) = rest.strip_prefix('$') {
            result.push('$');
            raw = literal;
            continue;
        }
        let (reference, remaining) = rest
            .strip_prefix('{')
            .and_then(|s| s.split_once('}'))
            .context(
                "invalid Score substitution, use ${metadata.name} or a declared resource output",
            )?;
        raw = remaining;
        if reference == "metadata.name" {
            result.push_str(name);
        } else if let Some(key) = reference.strip_prefix("resources.env.") {
            ensure!(
                environment,
                "declare resources.env with type environment before referencing it"
            );
            env_key(key)?;
            required.insert(key.into());
            if let Some(values) = supplied {
                let value = values
                    .get(key)
                    .filter(|v| !v.is_empty())
                    .context("missing or empty required environment input")?;
                ensure!(value.len() <= 16384, "environment input exceeds 16 KiB");
                result.push_str(value);
            }
        } else {
            bail!("unknown Score substitution or unsupported service output");
        }
        ensure!(result.len() <= 16384, "expanded variable exceeds 16 KiB");
    }
    result.push_str(raw);
    ensure!(
        result.len() <= 16384 && !result.chars().any(char::is_control),
        "variables require single-line strings of at most 16 KiB"
    );
    Ok(result)
}

fn read(
    yaml: &str,
    supplied: Option<&BTreeMap<String, String>>,
) -> Result<(Workload, BTreeSet<String>)> {
    ensure!(yaml.len() <= 65536, "Score document exceeds 64 KiB");
    // Reject alias-shaped tokens before deserializing. The YAML loader
    // expands aliases by value, which defeats the input bound and could
    // copy a variable value into a field displayed in a redacted preview.
    ensure!(
        !yaml
            .as_bytes()
            .windows(2)
            .any(|pair| pair[0] == b'*'
                && (pair[1].is_ascii_alphanumeric() || b"_-".contains(&pair[1]))),
        "Score does not accept YAML aliases, escape literal asterisks as \\u002a in double quotes"
    );
    let value: Value = serde_yaml::from_str(yaml).map_err(|error| match error.location() {
        Some(loc) => anyhow!(
            "invalid or duplicate Score YAML at line {}, column {}",
            loc.line(),
            loc.column()
        ),
        None => anyhow!("expected a single valid Score YAML document"),
    })?;
    let root = mapping(
        &value,
        "Score workload",
        &[
            "apiVersion",
            "metadata",
            "containers",
            "service",
            "resources",
        ],
    )?;
    ensure!(
        text(required_field(root, "apiVersion")?, "apiVersion")? == "score.dev/v1b1",
        "apiVersion must be score.dev/v1b1"
    );
    let metadata = mapping(required_field(root, "metadata")?, "metadata", &["name"])?;
    let name = label(required_field(metadata, "name")?, "metadata.name")?;
    let container = single(required_field(root, "containers")?, "containers")?;
    let fields = mapping(
        container,
        "container",
        &["image", "variables", "readinessProbe"],
    )?;
    let image = text(required_field(fields, "image")?, "container image")?;
    ensure!(
        valid_image(image),
        "image must be '.', a tagged image or a lowercase sha256 image reference"
    );
    let port = service_port(required_field(root, "service")?)?;
    let health_path = fields
        .get("readinessProbe")
        .map(|probe| readiness(probe, port))
        .transpose()?;
    let (services, environment) = resources(root.get("resources"))?;
    let mut variables = BTreeMap::new();
    let mut required = BTreeSet::new();
    let mut matched = 0;
    if let Some(values) = fields.get("variables") {
        let vars = mapping(values, "variables", &[])?;
        ensure!(
            vars.len() <= 256,
            "at most 256 container variables are supported"
        );
        for (key, value) in vars {
            let key = text(key, "variable name")?;
            env_key(key)?;
            let raw = text(value, "variable value")?;
            if image == "." && key == "PORT" {
                ensure!(
                    raw == port.to_string(),
                    "local builds require PORT to match the service targetPort exactly"
                );
            }
            if let Some(service) = services.iter().find(|s| s.variable == key) {
                ensure!(
                    raw == format!("${{resources.{}.url}}", service.name),
                    "managed database URL must exactly reference the declared service output"
                );
                matched += 1;
            } else {
                variables.insert(
                    key.into(),
                    expand(raw, &name, environment, &mut required, supplied)?,
                );
            }
        }
    }
    if image == "." {
        variables
            .entry("PORT".into())
            .or_insert_with(|| port.to_string());
        ensure!(
            variables.len() + services.len() <= 256,
            "at most 256 container variables are supported including PORT"
        );
    }
    ensure!(
        matched == services.len(),
        "each managed service requires its matching DATABASE_URL or REDIS_URL resource reference"
    );
    ensure!(
        !environment || !required.is_empty(),
        "resources.env is declared but unused"
    );
    Ok((
        Workload {
            name,
            image: image.into(),
            port,
            health_path,
            variables,
            services,
        },
        required,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    const MINIMAL: &str = include_str!("../../../examples/score.yaml");
    const SERVICES: &str = include_str!("../../../examples/score-services.yaml");
    const ENV: &str = include_str!("../../../examples/score-env.yaml");

    #[test]
    fn minimal_image_and_target_port_defaults() {
        let w = parse(MINIMAL).unwrap();
        assert_eq!(w.name, "welcome");
        assert_eq!(w.image, "nginx:alpine");
        assert_eq!(w.port, 80);
        assert!(w.health_path.is_none() && w.variables.is_empty() && w.services.is_empty());
        let digest = format!(
            "registry.example:5000/org/frontend@sha256:{}",
            "a".repeat(64)
        );
        assert_eq!(
            parse(&MINIMAL.replace("nginx:alpine", &digest))
                .unwrap()
                .image,
            digest
        );
    }

    #[test]
    fn service_urls_are_bindings_and_preview_has_no_values() {
        let w = parse(SERVICES).unwrap();
        assert_eq!(w.image, ".");
        assert_eq!(w.port, 8080);
        assert_eq!(w.health_path.as_deref(), Some("/ready"));
        assert_eq!(w.variables.len(), 2);
        assert_eq!(w.variables["APP_NAME"], "storefront");
        assert_eq!(w.variables["PORT"], "8080");
        let preview = preview(&SERVICES.replace("${metadata.name}", "SECRET_FOR_TEST")).unwrap();
        assert_eq!(
            preview,
            json!({
                "name":"storefront","image":".","port":8080,"health_path":"/ready",
                "variable_keys":["APP_NAME","DATABASE_URL","PORT","REDIS_URL"],
                "required_env":[],
                "services":[{"kind":"postgres","name":"db","variable":"DATABASE_URL"},
                            {"kind":"valkey","name":"cache","variable":"REDIS_URL"}]
            })
        );
    }

    #[test]
    fn local_build_has_an_unambiguous_port_even_during_preview() {
        let local = MINIMAL.replace("nginx:alpine", ".");
        assert_eq!(parse(&local).unwrap().variables["PORT"], "80");
        assert_eq!(preview(&local).unwrap()["variable_keys"], json!(["PORT"]));
        assert!(preview(&ENV.replace("\"3000\"", "\"4000\"")).is_err());
        assert!(preview(&ENV.replace("\"3000\"", "\"${resources.env.PORT}\"")).is_err());
    }

    #[test]
    fn supplied_values_are_explicit_and_never_reexpanded() {
        let keys = required_env(ENV).unwrap();
        assert_eq!(keys, BTreeSet::from(["STAGE".into(), "API_TOKEN".into()]));
        assert_eq!(
            preview(ENV).unwrap()["required_env"],
            json!(["API_TOKEN", "STAGE"])
        );
        assert!(parse(ENV).is_err());
        let mut env = BTreeMap::from([("STAGE".into(), "test".into())]);
        assert!(parse_with_env(ENV, &env).is_err());
        env.insert("API_TOKEN".into(), "${metadata.name}".into());
        let w = parse_with_env(ENV, &env).unwrap();
        assert_eq!(w.variables["API_TOKEN"], "${metadata.name}");
        assert_eq!(w.variables["RELEASE_NAME"], "orders-test");
        env.insert("EXTRA".into(), "no".into());
        assert!(parse_with_env(ENV, &env).is_err());
        env.remove("EXTRA");
        for bad in ["", "\0", "multi\nline"] {
            env.insert("STAGE".into(), bad.into());
            assert!(parse_with_env(ENV, &env).is_err());
        }
        let escaped = SERVICES.replace("${metadata.name}", "$${metadata.name}");
        assert_eq!(
            parse(&escaped).unwrap().variables["APP_NAME"],
            "${metadata.name}"
        );
    }

    #[test]
    fn unsupported_fields_and_missing_required_structures_fail_closed() {
        for malformed in [
            "",
            "---",
            "{}",
            "apiVersion: score.dev/v1b1",
            "metadata: 1",
            "[null]",
        ] {
            assert!(preview(malformed).is_err());
        }
        assert!(preview(&" ".repeat(65537)).is_err());
        assert!(preview(&SERVICES.replace("/ready", &format!("/{}", "x".repeat(512)))).is_err());
        let alias = SERVICES.replace(
            "APP_NAME: \"${metadata.name}\"",
            "TOKEN: &token secret\n      *token: name",
        );
        assert_ne!(alias, SERVICES);
        assert!(preview(&alias).is_err());
        assert!(preview(&format!("{MINIMAL}---\n{MINIMAL}")).is_err());
        for (from, to) in [
            ("score.dev/v1b1", "score.dev/v1b2"),
            ("metadata:", "extension: true\nmetadata:"),
            ("name: storefront", "annotations: {}\n  name: storefront"),
            ("name: storefront", "name: a"),
            ("app:", "App:"),
            ("app:", "other: { image: '.' }\n  app:"),
            ("image: .", "command: [true]\n    image: ."),
            ("image: .", "image: .\n    image: ."),
            ("http:", "other: { port: 80 }\n    http:"),
            ("port: 80\n", "port: 0\n"),
            ("targetPort: 8080", "targetPort: 65536"),
            ("targetPort: 8080", "targetPort: '8080'"),
            ("protocol: TCP", "protocol: UDP"),
            ("scheme: HTTP", "scheme: HTTPS"),
            ("scheme: HTTP", "host: other"),
            ("readinessProbe:", "livenessProbe:"),
            ("httpGet:", "exec:"),
            ("path: /ready", "path: //other/path"),
            ("path: /ready", "path: /../escape"),
            ("path: /ready", "path: /ready?token=redacted"),
            ("port: 8080", "port: 3000"),
            ("type: postgres", "type: arbitrary"),
            ("type: postgres", "type: postgres\n    params: {}"),
            ("type: valkey", "type: postgres"),
            ("DATABASE_URL:", "DB:"),
            ("resources.db.url", "resources.unknown.url"),
            ("resources.db.url", "resources.cache.url"),
            ("resources.cache.url", "resources.cache.password"),
            ("PORT: \"8080\"", "PORT: 8080"),
            ("PORT: \"8080\"", "PORT: false"),
            ("PORT: \"8080\"", "PORT: null"),
            ("PORT: \"8080\"", "PORT: [one,two]"),
            ("PORT: \"8080\"", "PORT: 'x'\n      PORT: 'y'"),
            ("PORT: \"8080\"", "PORT: '${UNKNOWN}'"),
            ("PORT:", "BAD=NAME:"),
        ] {
            let yaml = SERVICES.replace(from, to);
            assert_ne!(yaml, SERVICES);
            assert!(
                preview(&yaml).is_err(),
                "unexpectedly accepted change to {from}"
            );
        }
    }

    #[test]
    fn malformed_input_does_not_expose_yaml_or_secret_values() {
        for invalid in [
            "image: 'SECRET_FOR_TEST'",
            "image: 'SECRET_FOR_TEST",
            "SECRET_FOR_TEST: ignored",
            "image: .\n    variables: {key: !SECRET_FOR_TEST value}",
            "image: .\n    variables: {key: '${SECRET_FOR_TEST}'}",
            "image: .\n    variables: {key: true, key: SECRET_FOR_TEST}",
        ] {
            let err = preview(&MINIMAL.replace("image: nginx:alpine", invalid)).unwrap_err();
            assert!(!format!("{err:#}").contains("SECRET_FOR_TEST"));
        }
        for bad in [
            "-v:tag",
            "https://example.com/image:tag",
            "user:password@example.com/foo:tag",
            "name",
            "name:",
            "sha256:abcd",
            "a/../image:tag",
            "a//image:tag",
            "a:65536/app:foo",
            "bad name:version",
            "test@sha256:0000",
            "/tmp:tag",
            "app:1;cmd",
            "image:${metadata.name}",
        ] {
            assert!(!valid_image(bad));
        }
    }
}
