use super::*;

fn repository(root: &Path) -> Repository {
    std::fs::create_dir_all(root).unwrap();
    Repository::init_opts(
        root,
        git2::RepositoryInitOptions::new().initial_head("main"),
    )
    .unwrap()
}

fn commit(repo: &Repository, branch: &str, content: &str, parent: Option<git2::Oid>) -> git2::Oid {
    std::fs::write(repo.workdir().unwrap().join("marker"), content).unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new("marker")).unwrap();
    index.write().unwrap();
    let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
    let signature = git2::Signature::now("Fixture", "fixture@example.test").unwrap();
    let parents = parent.map(|id| repo.find_commit(id).unwrap());
    repo.commit(
        Some(&format!("refs/heads/{branch}")),
        &signature,
        &signature,
        content,
        &tree,
        &parents.iter().collect::<Vec<_>>(),
    )
    .unwrap()
}

#[tokio::test]
async fn real_checkouts_isolate_same_basename_origins_and_branches_and_follow_history() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let a = repository(&dir.path().join("a/api"));
    let b = repository(&dir.path().join("b/api"));
    let first = commit(&a, "main", "a-main", None);
    let feature = commit(&a, "feature", "a-feature", Some(first));
    let other = commit(&b, "main", "b-main", None);
    let url_a = a.workdir().unwrap().to_str().unwrap();
    let url_b = b.workdir().unwrap().to_str().unwrap();
    let data = dir.path().join("controller");
    let app = Uuid::new_v4();
    let (main_path, sha) = clone_or_fetch(url_a, "main", None, app, &data).await?;
    assert_eq!(sha, first.to_string());
    let (feature_path, sha) = clone_or_fetch(url_a, "feature", None, app, &data).await?;
    assert_eq!(sha, feature.to_string());
    let (other_path, sha) = clone_or_fetch(url_b, "main", None, app, &data).await?;
    assert_eq!(sha, other.to_string());
    assert_ne!(main_path, feature_path);
    assert_ne!(main_path, other_path);
    assert_eq!(std::fs::read_to_string(main_path.join("marker"))?, "a-main");
    assert_eq!(
        std::fs::read_to_string(feature_path.join("marker"))?,
        "a-feature"
    );
    assert_eq!(
        std::fs::read_to_string(other_path.join("marker"))?,
        "b-main"
    );

    let next = commit(&a, "main", "a-next", Some(first));
    let (again, sha) = clone_or_fetch(url_a, "main", None, app, &data).await?;
    assert_eq!(again, main_path);
    assert_eq!(sha, next.to_string());
    assert_eq!(std::fs::read_to_string(main_path.join("marker"))?, "a-next");
    assert_eq!(
        std::fs::read_to_string(feature_path.join("marker"))?,
        "a-feature"
    );
    // A reachable historical request is exact; an unrelated branch is rejected.
    let (_, sha) = clone_or_fetch(url_a, "main", Some(&first.to_string()), app, &data).await?;
    assert_eq!(sha, first.to_string());
    assert_eq!(std::fs::read_to_string(main_path.join("marker"))?, "a-main");
    assert!(
        clone_or_fetch(url_a, "main", Some(&feature.to_string()), app, &data)
            .await
            .is_err()
    );
    a.reference("refs/heads/main", first, true, "fixture rewind")?;
    let (_, sha) = clone_or_fetch(url_a, "main", None, app, &data).await?;
    assert_eq!(sha, first.to_string());
    // Reusing a tampered checkout must fail before building another origin.
    Repository::open(&main_path)?.remote_set_url("origin", url_b)?;
    assert!(clone_or_fetch(url_a, "main", None, app, &data)
        .await
        .is_err());
    Ok(())
}

#[tokio::test]
async fn disk_archive_filters_history_and_ignored_secrets_and_streams_in_chunks() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("source");
    let repo = repository(&root);
    commit(&repo, "main", "source", None);
    std::fs::write(root.join(".git/fixture-secret"), "historical-secret")?;
    std::fs::write(root.join("Dockerfile"), "FROM scratch\nCOPY . /\n")?;
    std::fs::write(
        root.join(".dockerignore"),
        ".env\nsecrets\nDockerfile\n.dockerignore\n",
    )?;
    std::fs::write(root.join(".env"), "private-env")?;
    std::fs::create_dir(root.join("secrets"))?;
    std::fs::write(root.join("secrets/token"), "private-token")?;
    let payload = std::fs::File::create(root.join("payload"))?;
    payload.set_len(8 << 20)?;
    let archive = dir.path().join("context.tar");
    let mut builder = tar::Builder::new(std::fs::File::create(&archive)?);
    append_context(
        &mut builder,
        &root,
        &root,
        &DockerIgnore::load(&root)?,
        Path::new("Dockerfile"),
    )?;
    builder.finish()?;
    drop(builder);
    let mut paths = tar::Archive::new(std::fs::File::open(&archive)?)
        .entries()?
        .map(|entry| Ok(entry?.path()?.into_owned()))
        .collect::<Result<Vec<_>>>()?;
    paths.sort();
    assert_eq!(
        paths,
        [".dockerignore", "Dockerfile", "marker", "payload"].map(PathBuf::from)
    );
    let size = std::fs::metadata(&archive)?.len();
    let mut stream = tokio_util::io::ReaderStream::new(tokio::fs::File::open(&archive).await?);
    let mut bytes = 0;
    let mut chunks = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        assert!(chunk.len() <= 4096);
        bytes += chunk.len() as u64;
        chunks += 1;
    }
    assert_eq!(bytes, size);
    assert!(chunks > 1);
    Ok(())
}
