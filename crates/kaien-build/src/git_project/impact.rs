//! A shallow checkout still has the complete tree. Hash all unknown paths,
//! omitting only explicitly independent siblings. Compare to the signed
//! serving receipt, never the webhook's "before" revision.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

type Graph = BTreeMap<String, Vec<String>>;

fn closure(graph: &Graph, root: &str) -> Result<BTreeSet<String>> {
    ensure!(
        graph.len() <= 128 && graph.contains_key(root),
        "Invalid impact root"
    );
    let mut done = BTreeSet::new();
    fn visit(
        g: &Graph,
        path: &str,
        seen: &mut BTreeSet<String>,
        done: &mut BTreeSet<String>,
    ) -> Result<()> {
        if done.contains(path) {
            return Ok(());
        }
        ensure!(seen.insert(path.into()), "Dependency cycle");
        for dep in g.get(path).context("Unknown dependency")? {
            visit(g, dep, seen, done)?;
        }
        seen.remove(path);
        done.insert(path.into());
        Ok(())
    }
    for p in graph.keys() {
        ensure!(
            p.len() <= 512
                && p.split('/').count() <= 16
                && p.split('/').all(segment)
                && !graph.keys().any(|q| q.starts_with(&format!("{p}/"))),
            "Overlapping or invalid roots"
        );
        visit(graph, p, &mut BTreeSet::new(), &mut done)?;
    }
    done.clear();
    visit(graph, root, &mut BTreeSet::new(), &mut done)?;
    Ok(done)
}

pub(super) fn fingerprint(
    repo: &Repository,
    tree: &Tree<'_>,
    root: &str,
    graph: &Graph,
) -> Result<Value> {
    let deps = closure(graph, root)?;
    let mut excluded = BTreeSet::new();
    for p in graph.keys() {
        ensure!(
            tree.get_path(Path::new(p))?.filemode() == 0o040000,
            "Missing dependency directory"
        );
        if !deps.contains(p) {
            excluded.insert(p.clone());
        }
    }
    fn hash(
        repo: &Repository,
        t: &Tree<'_>,
        prefix: &str,
        skip: &BTreeSet<String>,
        out: &mut Sha256,
        budget: &mut usize,
    ) -> Result<()> {
        for entry in t {
            *budget = budget.checked_sub(1).context("Impact tree too large")?;
            let path = format!("{prefix}{}", entry.name().context("Unsupported name")?);
            if skip.contains(&path) {
                continue;
            }
            let sub = format!("{path}/");
            if skip.iter().any(|s| s.starts_with(&sub)) {
                hash(repo, &repo.find_tree(entry.id())?, &sub, skip, out, budget)?;
            } else {
                out.update((path.len() as u64).to_be_bytes());
                out.update(path.as_bytes());
                out.update(entry.filemode().to_be_bytes());
                out.update(entry.id().as_bytes());
            }
        }
        Ok(())
    }
    let mut digest = Sha256::new();
    hash(repo, tree, "", &excluded, &mut digest, &mut 20000)?;
    Ok(json!({"sha256":format!("{:x}",digest.finalize()),"watch":deps,"independent":excluded}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_trees_and_shared_changes() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init_bare(dir.path()).unwrap();
        let graph: Graph =
            serde_json::from_value(json!({"api":["lib"],"lib":["shared"],"web":[],"shared":[]}))
                .unwrap();
        let calc = |changed: &str| {
            let mut root = repo.treebuilder(None).unwrap();
            for name in ["api", "web", "lib", "shared", "other"] {
                let mut child = repo.treebuilder(None).unwrap();
                child
                    .insert(
                        "file",
                        repo.blob(if name == changed { b"2" } else { b"1" })
                            .unwrap(),
                        0o100644,
                    )
                    .unwrap();
                root.insert(name, child.write().unwrap(), 0o040000).unwrap();
            }
            let tree = repo.find_tree(root.write().unwrap()).unwrap();
            fingerprint(&repo, &tree, "api", &graph).unwrap()
        };
        assert_eq!(calc(""), calc("web"));
        for changed in ["shared", "lib", "api", "other"] {
            assert_ne!(calc(""), calc(changed));
        }
        let mut bad = graph.clone();
        bad.insert("lib".into(), vec!["api".into()]);
        assert!(closure(&bad, "api").is_err());
        assert!(closure(&graph, "renamed").is_err());
    }
}
