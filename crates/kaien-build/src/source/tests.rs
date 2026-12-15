use super::*;
use std::fs;

#[tokio::test]
#[ignore = "Requires a disposable Linux host with local Docker, BuildKit and Railpack"]
async fn local_buildkit() -> Result<()> {
    let source = tempfile::tempdir()?;
    fs::write(
        source.path().join("package.json"),
        r#"{"name":"kaien-build-test","private":true,"version":"0.1.0","scripts":{"start":"node index.js"},"engines":{"node":"22"}}"#,
    )?;
    fs::write(source.path().join("index.js"), "console.log('hello')")?;
    fs::write(
        source.path().join("Dockerfile"),
        "FROM scratch\nCOPY index.js /index.js\n",
    )?;
    for kind in ["dockerfile", "railpack"] {
        check_builder(kind).await?;
        let prep = prepare(source.path(), kind).await?;
        println!("{}", prep.summary);
        let id = prep.build("/var/run/docker.sock").await?;
        println!("{kind} local ID = {id}");
        assert!(kaien_state::fleet::is_digest(&id));
    }
    Ok(())
}

#[tokio::test]
async fn dockerfile_precedence_freezes_filtered_source_and_cleans_up() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir()?;
    let dir = root.path();
    fs::create_dir(dir.join("app"))?;
    fs::write(dir.join(".gitignore"), "ignored\n")?;
    fs::write(
        dir.join(".dockerignore"),
        "Dockerfile\n*.tmp\n!.env\n!score.yaml\n",
    )?;
    fs::write(
        dir.join("Dockerfile"),
        "FROM scratch\nEXPOSE 80\nFROM scratch\nEXPOSE 53/udp 8100/tcp\nENV token=PLAN_SECRET\n",
    )?;
    fs::write(dir.join("app/server"), "first")?;
    let baseline = prepare(dir, "auto").await?;
    assert_eq!(baseline.summary["builder"], "dockerfile");
    assert_eq!(baseline.summary["port"], 8100);
    assert!(!baseline.summary.to_string().contains("PLAN_SECRET"));
    assert!(kaien_state::fleet::is_digest(&baseline.source_hash));
    assert!(kaien_state::fleet::is_digest(&baseline.plan_hash));
    let blocked = [
        ".git/config",
        ".env",
        ".env.local",
        "other.env",
        "app/score.yaml",
        "score.yaml",
        "app/key.pem",
        "kaien.toml",
        "kaien.db-wal",
        "node_modules/app",
        "app/.ssh/key",
        "credentials.json",
        "app/.npmrc",
        "ignored",
        "app/tmp.tmp",
    ];
    for name in blocked {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, "SECRET")?;
    }
    let frozen = prepare(dir, "dockerfile").await?;
    assert_eq!(frozen.summary, baseline.summary);
    let work = frozen.work.path().to_owned();
    assert_eq!(work.metadata()?.permissions().mode() & 0o777, 0o700);
    let context = work.join("context");
    assert_eq!(context.join("app").metadata()?.mode() & 0o777, 0o755);
    for name in blocked {
        assert!(!context.join(name).exists(), "{name}");
    }
    fs::write(dir.join("app/server"), "changed")?;
    assert_eq!(fs::read_to_string(context.join("app/server"))?, "first");
    snapshot::verify(&context, &frozen.source_hash)?;
    let changed = prepare(dir, "auto").await?;
    assert_ne!(frozen.source_hash, changed.source_hash);
    assert_eq!(frozen.plan_hash, changed.plan_hash);
    fs::set_permissions(dir.join("app/server"), fs::Permissions::from_mode(0o755))?;
    assert_ne!(changed.source_hash, prepare(dir, "auto").await?.source_hash);
    fs::write(context.join(".env"), "injected")?;
    assert!(snapshot::verify(&context, &frozen.source_hash).is_err());
    drop(frozen);
    assert!(!work.exists());
    Ok(())
}

#[tokio::test]
async fn refuse_links_and_limit_oversize_or_malformed_input() -> Result<()> {
    use std::os::unix::fs::symlink;
    let outside = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let dir = root.path();
    let secret = outside.path().join("outside");
    fs::write(&secret, "OUTSIDE_SECRET")?;
    fs::write(dir.join("app"), "hi")?;
    assert!(prepare(dir, "unknown").await.is_err());
    assert!(prepare(dir, "dockerfile").await.is_err());
    fs::write(dir.join("Dockerfile"), "FROM scratch\n")?;
    for (name, target) in [
        (".dockerignore", secret.as_path()),
        ("dir", outside.path()),
        ("linked", secret.as_path()),
    ] {
        let path = dir.join(name);
        symlink(target, &path)?;
        assert!(prepare(dir, "auto").await.is_err());
        fs::remove_file(path)?;
    }
    fs::hard_link(&secret, dir.join("hard"))?;
    assert!(prepare(dir, "auto").await.is_err());
    fs::remove_file(dir.join("hard"))?;
    let file = fs::File::create(dir.join("large"))?;
    file.set_len((64 << 20) + 1)?;
    assert!(prepare(dir, "auto").await.is_err());
    fs::remove_file(dir.join("large"))?;
    fs::write(dir.join(".dockerignore"), "[".repeat(65537))?;
    assert!(prepare(dir, "auto").await.is_err());
    Ok(())
}

#[tokio::test]
async fn railpack_plan_hash_and_port_are_the_only_extracted_data() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::create_dir(dir.path().join("plan"))?;
    let plan = dir.path().join(PLAN);
    fs::write(
        &plan,
        r#"{"steps":[],"deploy":{"variables":{"PORT":"8080","API_TOKEN":"secret"}}}"#,
    )?;
    let (hash, port) = read_plan(dir.path(), true).await?;
    assert!(kaien_state::fleet::is_digest(&hash));
    assert_eq!(port, Some(8080));
    fs::write(
        &plan,
        r#"{"steps":[],"deploy":{"variables":{"PORT":"65536"}}}"#,
    )?;
    let (changed, port) = read_plan(dir.path(), true).await?;
    assert_ne!(changed, hash);
    assert_eq!(port, None);
    fs::write(&plan, "{secret}")?;
    assert!(!read_plan(dir.path(), true)
        .await
        .unwrap_err()
        .to_string()
        .contains("secret"));
    Ok(())
}

#[tokio::test]
async fn subprocess_environment_and_failed_build_output_are_private() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let archive = dir.path().join("artifact");
    let mut cmd = command("/usr/bin/env", dir.path(), dir.path())?;
    let result = cmd.stdout(Stdio::piped()).output().await?;
    let text = std::str::from_utf8(&result.stdout)?;
    assert!(text
        .lines()
        .all(|l| matches!(l.split_once('=').unwrap().0, "HOME" | "TMPDIR" | "PATH")));
    let mut fail = command("/bin/sh", dir.path(), dir.path())?;
    fail.args(["-c", "echo SECRET >&2; echo partial; exit 1"]);
    assert!(!export(fail, &archive)
        .await
        .unwrap_err()
        .to_string()
        .contains("SECRET"));
    assert!(socket_path("tcp://127.0.0.1:1234").is_err());
    assert!(socket_path("ssh://localhost").is_err());
    assert!(socket_path("unix://relative").is_err());
    assert!(socket_path(archive.to_str().unwrap()).is_err());
    Ok(())
}

#[tokio::test]
async fn builder_probe_rejects_unknown_builders_and_bounds_output() -> Result<()> {
    assert!(check_builder("auto").await.is_err());
    let dir = tempfile::tempdir()?;
    let cmd = |script: &str| -> Result<Command> {
        let mut cmd = command("/bin/sh", dir.path(), dir.path())?;
        cmd.args(["-c", script]);
        Ok(cmd)
    };
    assert_eq!(probe(cmd("echo 1")?).await?, "1");
    assert!(probe(cmd("printf '%300s' oversize")?).await.is_err());
    let error = probe(cmd("echo SECRET; echo SECRET >&2; exit 1")?)
        .await
        .unwrap_err();
    assert!(!format!("{error:#}").contains("SECRET"));
    Ok(())
}

#[test]
fn shared_railpack_cache_rejects_foreign_or_writable_paths_and_links() -> Result<()> {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let home = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let tmp = home.path();
    let uid = tmp.metadata()?.uid();
    let root = tmp.join("railpack");
    let dir = root.join("mise");
    mise_cache(tmp, uid, false)?;
    assert!(!root.exists(), "doctor created a cache");
    symlink(tmp, &root)?;
    assert!(mise_cache(tmp, uid, true).is_err());
    fs::remove_file(&root)?;
    mise_cache(tmp, uid, true)?;
    assert_eq!(dir.metadata()?.mode() & 0o777, 0o700);
    assert!(mise_cache(tmp, uid.wrapping_add(1), false).is_err());
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o775))?;
    assert!(mise_cache(tmp, uid, true).is_err());
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755))?;
    let binary = dir.join("mise-2026.12.3");
    symlink("/bin/sh", &binary)?;
    assert!(mise_cache(tmp, uid, false).is_err());
    fs::remove_file(&binary)?;
    fs::write(&binary, "placeholder")?;
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755))?;
    mise_cache(tmp, uid, false)?;
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o777))?;
    assert!(mise_cache(tmp, uid, true).is_err());
    Ok(())
}
