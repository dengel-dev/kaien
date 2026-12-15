use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::tempdir;

fn deploy(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kaien"))
        .current_dir(root)
        .arg("deploy")
        .args(args)
        .output()
        .unwrap()
}

const IMAGE: &str = "apiVersion: score.dev/v1b1
metadata:
  name: example
containers:
  web:
    image: nginx:alpine
    variables:
      KEY: '${resources.env.TEST_KEY}'
service:
  ports:
    http:
      port: 80
resources:
  env:
    type: environment
";

#[test]
fn preview_requires_no_controller_or_builder_and_redacts_values() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("demo");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("score.yaml"), IMAGE).unwrap();
    fs::write(dir.join("kaien.toml"), "untrusted invalid config").unwrap();
    fs::write(tmp.path().join("inputs"), "TEST_KEY=synthetic-secret=2").unwrap();
    for args in [
        vec!["--plan"],
        vec![".", "--plan", "--env-file", "../inputs"],
    ] {
        let out = deploy(&dir, &args);
        assert!(out.status.success(), "{:?}", out);
        let plan: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(plan["required_env"][0], "TEST_KEY");
        assert_eq!(plan["builder"], "image");
        assert_eq!(plan["domain"], "example.localhost");
        assert!(!format!("{out:?}").contains("synthetic-secret"));
    }
    for args in [
        vec!["--yes"],
        vec!["--plan", "--port", "99"],
        vec!["--plan", "--bind", "db"],
        vec!["--plan", "--env-file", "kaien.toml"],
        vec!["--plan", "--builder", "railpack"],
    ] {
        assert!(!deploy(&dir, &args).status.success());
    }
    fs::write(
        dir.join("score.yaml"),
        format!("{IMAGE}unsupported: synthetic-secret"),
    )
    .unwrap();
    let out = deploy(&dir, &["--plan"]);
    assert!(!out.status.success());
    assert!(!format!("{out:?}").contains("synthetic-secret"));
}

#[test]
fn dockerfile_plan_tracks_source_and_ignores_runtime_inputs() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("Hello_World");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("Dockerfile"), "FROM busybox\nEXPOSE 3000\n").unwrap();
    let plan = || {
        let out = deploy(&dir, &["--plan"]);
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let p = plan();
    assert_eq!(p["name"], "hello-world");
    assert_eq!(p["port"], 3000);
    assert_eq!(p["builder"], "dockerfile");
    fs::write(dir.join(".env"), "SECRET=runtime").unwrap();
    assert_eq!(p, plan());
    fs::write(dir.join("app"), "changed").unwrap();
    assert_ne!(p["source_hash"], plan()["source_hash"]);
}
