//! Offline, bounded hints. Never a source of approval or executable commands.
use super::snapshot::{excluded, filters, READ};
use crate::DockerIgnore;
use anyhow::{ensure, Result};
use kaien_state::models::Capacity;
use rustix::fs::{open, openat, statat, AtFlags, Dir, FileType, Mode, OFlags};
use serde_json::{json, Value};
use std::{collections::BTreeSet, fs::File, io::Read, os::unix::fs::MetadataExt, path::Path};

pub mod vercel;

const MAX_FILE_BYTES: u64 = 128 << 10;
const MAX_SCAN_BYTES: u64 = 8 << 20;

#[derive(Default)]
struct Scan {
    migration: Option<vercel::Project>,
    entries: usize,
    bytes: u64,
    partial: bool,
    apps: Vec<Value>,
}

fn hints(data: &str, vars: &mut BTreeSet<String>, services: &mut BTreeSet<&'static str>) {
    for prefix in [
        "process.env.",
        "os.environ[",
        "os.getenv(",
        "os.environ.get(",
        "env::var(",
        "os.Getenv(",
        "${",
    ] {
        for (_, rest) in data
            .match_indices(prefix)
            .map(|(i, m)| (i, &data[i + m.len()..]))
        {
            let rest = rest.trim_start_matches([' ', '\'', '"']);
            let name = rest
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .next()
                .unwrap_or("");
            if (1..=64).contains(&name.len())
                && name.starts_with(|c: char| c.is_ascii_uppercase() || c == '_')
                && name.bytes().all(|b| !b.is_ascii_lowercase())
                && vars.len() < 64
            {
                vars.insert(name.to_owned());
            }
        }
    }
    for (pattern, service) in [
        ("\"pg\"", "PostgreSQL"),
        ("psycopg", "PostgreSQL"),
        ("postgres", "PostgreSQL"),
        ("redis", "Redis"),
        ("mysql", "MySQL"),
        ("mongodb", "MongoDB"),
        ("DATABASE_URL", "Database"),
    ] {
        if data.contains(pattern) {
            services.insert(service);
        }
    }
}

type Hints = (BTreeSet<String>, BTreeSet<&'static str>);
impl Scan {
    fn visit(
        &mut self,
        dir: &File,
        root: &str,
        ignore: &DockerIgnore,
        depth: usize,
    ) -> Result<Hints> {
        if depth > 10 || self.apps.len() >= 64 {
            self.partial = true;
            return Ok(Default::default());
        }
        let mut names = vec![];
        for item in Dir::read_from(dir)? {
            let item = item?;
            let name = item.file_name().to_str()?;
            if name == "." || name == ".." {
                continue;
            }
            self.entries += 1;
            ensure!(
                self.entries <= 20000,
                "Analysis exceeds 20000 entries. Select a smaller directory"
            );
            if name.starts_with('.')
                || (excluded(name) && name != "score.yaml")
                || matches!(name, "dist" | "build" | "vendor" | "venv")
            {
                continue;
            }
            if name.chars().any(char::is_control) {
                self.partial = true;
                continue;
            }
            names.push(name.to_string());
        }
        names.sort();
        let mut children = vec![];
        let (mut runtimes, mut vars, mut services, mut ports) = (
            BTreeSet::new(),
            BTreeSet::new(),
            BTreeSet::new(),
            BTreeSet::new(),
        );
        let (mut docker, mut score, mut worker) = (false, false, false);
        for name in names {
            let meta = statat(dir, &name, AtFlags::SYMLINK_NOFOLLOW)?;
            let kind = FileType::from_raw_mode(meta.st_mode);
            let path = if root == "." {
                name.clone()
            } else {
                format!("{root}/{name}")
            };
            if ignore.is_ignored(Path::new(&path), kind == FileType::Directory) {
                continue;
            }
            match kind {
                FileType::Directory => {
                    children.push((name, path));
                    continue;
                }
                FileType::RegularFile => (),
                _ => {
                    self.partial = true;
                    continue;
                }
            }
            let runtime = match name.as_str() {
                "Dockerfile" => {
                    docker = true;
                    None
                }
                "score.yaml" => {
                    score = true;
                    None
                }
                "vercel.json" if self.migration.is_some() => None,
                "package.json" => Some("Node.js"),
                "Cargo.toml" => Some("Rust"),
                "pyproject.toml" | "requirements.txt" | "Pipfile" => Some("Python"),
                "go.mod" => Some("Go"),
                "Gemfile" => Some("Ruby"),
                "composer.json" => Some("PHP"),
                "Procfile" => None,
                _ if matches!(
                    name.rsplit('.').next(),
                    Some(
                        "ts" | "js"
                            | "tsx"
                            | "jsx"
                            | "mjs"
                            | "cjs"
                            | "vue"
                            | "svelte"
                            | "astro"
                            | "rs"
                            | "go"
                            | "py"
                    )
                ) =>
                {
                    None
                }
                _ => continue,
            };
            if let Some(lang) = runtime {
                runtimes.insert(lang);
            }
            let limit = MAX_FILE_BYTES.min(MAX_SCAN_BYTES - self.bytes);
            if limit == 0 || meta.st_size as u64 > limit || meta.st_nlink != 1 {
                self.partial = true;
                continue;
            }
            let input = File::from(openat(dir, &name, READ, Mode::empty())?);
            let m = input.metadata()?;
            ensure!(m.is_file() && m.nlink() == 1, "Analysis input changed");
            if m.len() > limit {
                self.partial = true;
                continue;
            }
            let mut bytes = Vec::new();
            (&input).take(limit).read_to_end(&mut bytes)?;
            self.bytes += bytes.len() as u64;
            if bytes.len() as u64 != m.len() || input.metadata()?.len() != m.len() {
                self.partial = true;
                continue;
            }
            let Ok(data) = std::str::from_utf8(&bytes) else {
                self.partial = true;
                continue;
            };
            if let Some(project) = &mut self.migration {
                project.observe(&path, data);
            }
            if name != "vercel.json" {
                hints(data, &mut vars, &mut services);
            }
            if name == "package.json" {
                if let Ok(pkg) = serde_json::from_str::<Value>(data) {
                    if pkg["dependencies"]["next"].is_string()
                        || pkg["devDependencies"]["next"].is_string()
                    {
                        runtimes.insert("Next.js");
                    }
                    worker |= pkg["scripts"]["worker"].is_string()
                        && !pkg["scripts"]["start"].is_string();
                } else {
                    self.partial = true
                }
            }
            if vars.len() >= 64 && self.migration.is_some() {
                self.partial = true;
            }
            if name == "Dockerfile" {
                for line in data.lines() {
                    let mut words = line.split_ascii_whitespace();
                    if words
                        .next()
                        .is_some_and(|w| w.eq_ignore_ascii_case("EXPOSE"))
                    {
                        for word in words.take_while(|w| !w.starts_with('#')) {
                            if let Ok(p) = word.trim_end_matches("/tcp").parse::<u16>() {
                                if p > 0 && ports.len() < 16 {
                                    ports.insert(p);
                                }
                            }
                        }
                    }
                }
            }
            if name == "Procfile" {
                worker |= data.lines().any(|s| s.starts_with("worker:"));
            }
        }
        let app = docker || score || !runtimes.is_empty();
        let index = self.apps.len();
        if app {
            self.apps.push(Value::Null);
        }
        for (name, path) in children {
            let child = File::from(openat(dir, &name, READ | OFlags::DIRECTORY, Mode::empty())?);
            let (keys, db) = self.visit(&child, &path, ignore, depth + 1)?;
            vars.extend(keys);
            services.extend(db);
        }
        if app {
            let builder = if score {
                "Score"
            } else if docker {
                "Dockerfile"
            } else {
                "Railpack"
            };
            self.apps[index] = json!({"root":root,"runtime":runtimes,"builder":builder,"ports":ports,"variables":vars.iter().take(64).collect::<Vec<_>>(),"services":services,"worker_hint":worker||root.ends_with("worker")});
        }
        if !app {
            return Ok((vars, services));
        }
        Ok(Default::default())
    }
}

pub fn estimate(spec: &Capacity, count: u32) -> Result<Value> {
    let n = u64::from(count);
    let ram = u64::from(spec.app_mib);
    let cpu = u64::from(spec.app_mcpu);
    ensure!(
        ram > 0 && cpu > 0 && n > 0,
        "Provide nonzero app count, MiB and millicores"
    );
    let slots = (u64::from(spec.host_mib) / ram).min(u64::from(spec.host_mcpu) / cpu);
    let hosts = (slots > 0).then(|| n.div_ceil(slots));
    let total = hosts.zip(spec.monthly_cents).map(|(h, c)| h * u64::from(c));
    let price = total
        .map(|c| format!("EUR {}.{:02}/month", c / 100, c % 100))
        .unwrap_or_else(|| "price unknown".into());
    let summary = format!(
        "Estimate for {n} app(s) at {ram} MiB and {cpu} mCPU each, {slots} per host, {price}"
    );
    Ok(
        json!({"assumptions":spec,"apps":n,"total_mib":n*ram,"total_mcpu":n*cpu,"apps_per_host":slots,"hosts":hosts,"monthly_eur_cents":total,"per_app_eur_cents_rounded_up":total.map(|v|v.div_ceil(n)),"summary":summary}),
    )
}

pub fn analyze(root: &Path) -> Result<Value> {
    let dir = File::from(open(root, READ | OFlags::DIRECTORY, Mode::empty())?);
    let mut scan = Scan::default();
    scan.visit(&dir, ".", &filters(&dir)?, 0)?;
    let names = scan
        .apps
        .iter()
        .take(5)
        .map(|a| {
            format!(
                "{} ({})",
                a["root"].as_str().unwrap(),
                a["builder"].as_str().unwrap()
            )
        })
        .collect::<Vec<_>>();
    let summary = format!(
        "{} possible workloads{} - {}",
        scan.apps.len(),
        if scan.partial { " (partial scan)" } else { "" },
        names.join(", ")
    );
    Ok(json!({"summary":summary,"partial":scan.partial,"apps":scan.apps,"advisory":true}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn discovery_respects_context_ignore_rules_before_collecting_hints() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path();
        for dir in ["private", "web/src", "nested"] {
            fs::create_dir_all(p.join(dir)).unwrap();
        }
        fs::write(p.join(".gitignore"), "/private/\n*.py\n").unwrap();
        fs::write(
            p.join(".dockerignore"),
            "nested/package.json\nweb/src/local.js\n",
        )
        .unwrap();
        fs::write(p.join("private/Dockerfile"), "EXPOSE 1234").unwrap();
        fs::write(p.join("nested/package.json"), "{}").unwrap();
        fs::write(p.join("web/package.json"), "{}").unwrap();
        fs::write(p.join("web/src/local.js"), "process.env.PRIVATE_URL redis").unwrap();
        fs::write(
            p.join("web/src/check.py"),
            "os.getenv('PRIVATE_KEY') postgres",
        )
        .unwrap();
        fs::write(p.join("web/src/main.js"), "process.env.PUBLIC_URL").unwrap();
        let a = analyze(p).unwrap();
        assert_eq!(a["partial"], false);
        assert_eq!(a["apps"].as_array().unwrap().len(), 1);
        assert_eq!(a["apps"][0]["root"], "web");
        assert_eq!(a["apps"][0]["variables"], json!(["PUBLIC_URL"]));
        assert_eq!(a["apps"][0]["services"], json!([]));
    }

    #[test]
    fn discovery_rejects_symlinked_ignore_file() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path();
        fs::write(p.join("rules"), "private/").unwrap();
        std::os::unix::fs::symlink("rules", p.join(".dockerignore")).unwrap();
        assert!(analyze(p).is_err());
    }

    #[test]
    fn discovery_never_reads_beyond_remaining_budget() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path();
        let data = "process.env.OVER_BUDGET";
        fs::write(p.join("a.js"), data).unwrap();
        fs::write(p.join("package.json"), "{}").unwrap();
        let dir = File::open(p).unwrap();
        let mut scan = Scan {
            bytes: MAX_SCAN_BYTES - 2,
            ..Scan::default()
        };
        scan.visit(&dir, ".", &filters(&dir).unwrap(), 0).unwrap();
        assert_eq!(scan.bytes, MAX_SCAN_BYTES);
        assert!(scan.partial);
        assert_eq!(scan.apps[0]["variables"], json!([]));
    }

    #[test]
    fn discovery_is_bounded_and_read_only() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path();
        for dir in ["web/src", "api", "worker"] {
            fs::create_dir_all(p.join(dir)).unwrap();
        }
        fs::write(
            p.join("web/package.json"),
            r#"{"dependencies":{"next":"1"},"scripts":{"install":"touch PWN"}}"#,
        )
        .unwrap();
        fs::write(p.join("web/src/a.ts"), "process.env.API_URL").unwrap();
        fs::write(p.join("api/Cargo.toml"), "").unwrap();
        fs::write(p.join("api/Dockerfile"), "EXPOSE 9010/tcp").unwrap();
        fs::write(p.join("worker/requirements.txt"), "psycopg").unwrap();
        fs::write(p.join(".env"), "SECRET=never").unwrap();
        fs::write(p.join("worker/big.py"), vec![b'a'; 131073]).unwrap();
        std::os::unix::fs::symlink(p.join(".env"), p.join("api/a.js")).unwrap();
        let a = analyze(p).unwrap();
        assert_eq!(a, analyze(p).unwrap());
        assert_eq!(a["apps"][0]["ports"], json!([9010]));
        assert_eq!(a["apps"][1]["variables"], json!(["API_URL"]));
        assert_eq!(a["apps"][2]["services"], json!(["PostgreSQL"]));
        assert_eq!(a["partial"], true);
        assert!(!p.join("web/PWN").exists() && !a.to_string().contains("never"));
    }
    #[test]
    fn whole_hosts_and_cost() {
        let mut s = Capacity {
            app_mib: 256,
            app_mcpu: 500,
            host_mib: 2048,
            host_mcpu: 1000,
            monthly_cents: Some(1000),
        };
        let a = estimate(&s, 3).unwrap();
        assert_eq!(a["hosts"], 2);
        assert_eq!(a["per_app_eur_cents_rounded_up"], 667);
        s.monthly_cents = None;
        assert!(estimate(&s, 1).unwrap()["monthly_eur_cents"].is_null());
        s.host_mib = 1;
        assert!(estimate(&s, 3).unwrap()["hosts"].is_null());
        s.host_mib = 256;
        s.monthly_cents = Some(u32::MAX);
        assert_eq!(
            estimate(&s, u32::MAX).unwrap()["monthly_eur_cents"],
            u64::from(u32::MAX).pow(2)
        );
        assert!(estimate(&s, 0).is_err());
        s.app_mcpu = 0;
        assert!(estimate(&s, 1).is_err());
    }
}
