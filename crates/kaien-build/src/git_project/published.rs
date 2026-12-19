//! Read a single public Dengel Git snapshot. Its server speaks protocol v2
//! (ls-refs and fetch), while libgit2's HTTPS transport expects v0.
//! All object parsing and pack validation still belong to libgit2.
use super::*;
use reqwest::blocking::{Client, Response};
use std::io::{BufReader, Read, Write};

enum Packet {
    Data(Vec<u8>),
    Delimiter,
    Flush,
}

fn packet(reader: &mut impl Read) -> Result<Packet> {
    let mut prefix = [0; 4];
    reader.read_exact(&mut prefix)?;
    ensure!(
        prefix.iter().all(u8::is_ascii_hexdigit),
        "Invalid packet length"
    );
    match usize::from_str_radix(std::str::from_utf8(&prefix)?, 16)? {
        0 => Ok(Packet::Flush),
        1 => Ok(Packet::Delimiter),
        n @ 5..=65520 => {
            let mut data = vec![0; n - 4];
            reader.read_exact(&mut data)?;
            Ok(Packet::Data(data))
        }
        _ => bail!("Unexpected packet"),
    }
}

fn request(client: &Client, repo: &str, command: &str, args: &[&str]) -> Result<Response> {
    let line = |s: &str| format!("{:04x}{s}\n", s.len() + 5);
    let mut payload = line(&format!("command={command}"));
    payload.push_str("0001");
    for arg in args {
        payload.push_str(&line(arg));
    }
    payload.push_str("0000");
    let response = client
        .post(format!("{repo}/git-upload-pack"))
        .header("Git-Protocol", "version=2")
        .header("Content-Type", "application/x-git-upload-pack-request")
        .header("Accept", "application/x-git-upload-pack-result")
        .body(payload)
        .send()?;
    ensure!(
        response.status() == 200
            && response
                .headers()
                .get("Content-Type")
                .is_some_and(|v| v == "application/x-git-upload-pack-result"),
        "Public Git operation unavailable"
    );
    Ok(response)
}

fn tip(mut reader: impl Read) -> Result<git2::Oid> {
    let mut found = None;
    loop {
        match packet(&mut reader)? {
            Packet::Flush => break,
            Packet::Delimiter => bail!("Unexpected ref delimiter"),
            Packet::Data(data) => {
                let mut fields = std::str::from_utf8(&data)?.split_whitespace();
                let id = fields.next().context("Missing ref")?;
                if fields.next() == Some("refs/heads/main") {
                    ensure!(
                        found.is_none()
                            && id.len() == 40
                            && id.bytes().all(|b| b.is_ascii_hexdigit()),
                        "Invalid published ref"
                    );
                    found = Some(git2::Oid::from_str(id)?);
                }
            }
        }
    }
    found
        .filter(|oid| *oid != git2::Oid::ZERO_SHA1)
        .context("No published main")
}

fn shallow_line(data: &[u8], oid: git2::Oid) -> bool {
    let line = data.strip_suffix(b"\n").unwrap_or(data);
    line == b"shallow-info" || line == format!("shallow {oid}").as_bytes()
}

fn unpack(mut reader: impl Read, repo: &Repository, oid: git2::Oid) -> Result<()> {
    let odb = repo.odb()?;
    let mut pack = odb.packwriter()?;
    pack.progress(|p| p.total_objects() <= 100_000);
    let mut started = false;
    let mut count = 0;
    loop {
        count += 1;
        ensure!(count <= 100_000, "Too many Git packets");
        match packet(&mut reader)? {
            Packet::Flush if started => break,
            Packet::Delimiter if !started => (),
            Packet::Data(v) if !started && v == b"packfile\n" => started = true,
            Packet::Data(v) if !started && shallow_line(&v, oid) => (),
            Packet::Data(v) if started && v.first() == Some(&1) => pack.write_all(&v[1..])?,
            Packet::Data(v) if started && v.first() == Some(&2) => (),
            _ => bail!("Unexpected Git fetch response"),
        }
    }
    pack.commit()?;
    drop(pack);
    ensure!(
        repo.find_commit(oid)?.id() == oid,
        "Missing published commit"
    );
    repo.reference("refs/heads/main", oid, false, "published snapshot")?;
    Ok(())
}

fn client(timeout: u64) -> Result<Client> {
    Ok(Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(timeout))
        .build()?)
}

fn resolve_tip(client: &Client, remote: &str) -> Result<git2::Oid> {
    let refs = request(client, remote, "ls-refs", &["ref-prefix refs/heads/main"])?;
    tip(BufReader::new(refs.take(1 << 20)))
}

pub(super) fn head(remote: &str) -> Result<String> {
    Ok(resolve_tip(&client(12)?, remote)?.to_string())
}

pub(super) fn fetch(remote: &str, repo: &Repository) -> Result<()> {
    let client = client(44)?;
    let oid = resolve_tip(&client, remote)?;
    let pack = request(
        &client,
        remote,
        "fetch",
        &["no-progress", "deepen 1", &format!("want {oid}"), "done"],
    )?;
    unpack(BufReader::new(pack.take(256 << 20)), repo, oid)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn published_tip_requires_exact_and_unambiguous_main() {
        let packet = |branch: &str| {
            let payload = format!("{} refs/heads/{branch}\n", "1".repeat(40));
            format!("{:04x}{payload}", payload.len() + 4)
        };
        let main = packet("main");
        let other = packet("main-review");
        let input = format!("{other}{main}0000");
        assert_eq!(tip(input.as_bytes()).unwrap().to_string(), "1".repeat(40));
        for broken in [
            "".into(),
            "0000".into(),
            "ffff".into(),
            "00ag".into(),
            "0001".into(),
            format!("{other}0000"),
            format!("{main}{main}0000"),
            format!("{}0000", main.replace(&"1".repeat(40), &"0".repeat(40))),
            main,
        ] {
            assert!(tip(broken.as_bytes()).is_err());
        }
    }

    #[test]
    fn unpublished_proposal_cannot_be_selected_as_public_main() {
        let payload = format!("{} refs/dengel/proposals/1\n", "a".repeat(40));
        let proposal = format!("{:04x}{payload}0000", payload.len() + 4);
        assert!(tip(proposal.as_bytes()).is_err());

        let main = format!("{} refs/heads/main\n", "b".repeat(40));
        let both = format!(
            "{:04x}{payload}{:04x}{main}0000",
            payload.len() + 4,
            main.len() + 4
        );
        assert_eq!(tip(both.as_bytes()).unwrap().to_string(), "b".repeat(40));
    }
    #[test]
    fn git_may_omit_the_newline_on_a_shallow_boundary() {
        let oid = git2::Oid::from_str(&"a".repeat(40)).unwrap();
        for tail in ["", "\n"] {
            assert!(shallow_line(format!("shallow {oid}{tail}").as_bytes(), oid));
        }
        assert!(!shallow_line(format!("shallow {oid}x").as_bytes(), oid));
        assert!(!shallow_line(
            format!("shallow {oid}").as_bytes(),
            git2::Oid::ZERO_SHA1
        ));
    }
    #[test]
    fn incomplete_pack_never_publishes_main() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init_bare(dir.path()).unwrap();
        for bytes in [
            "0000",
            "000dpackfile\n0000",
            "000dpackfile\n0006\x03!0000",
            "000dpackfile\n0006\x01!0000",
        ] {
            assert!(unpack(bytes.as_bytes(), &repo, git2::Oid::ZERO_SHA1).is_err());
            assert!(repo.find_reference("refs/heads/main").is_err());
        }
    }
}
