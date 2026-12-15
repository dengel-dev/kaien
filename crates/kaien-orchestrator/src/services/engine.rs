use anyhow::{bail, ensure, Context, Result};
use kaien_state::ServiceTemplate;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::AsyncWriteExt,
    process::Command,
    time::{sleep, timeout},
};
use uuid::Uuid;

pub(super) struct Engine {
    pub id: Uuid,
    pg: bool,
    image: String,
    password: String,
}

fn version_parts(value: &str, pg: bool) -> Result<Vec<u16>> {
    ensure!(value.len() <= 16, "invalid version");
    let parts = value
        .split('.')
        .map(|s| s.parse::<u16>())
        .collect::<Result<Vec<_>, _>>()?;
    ensure!(
        parts.len() == if pg { 2 } else { 3 }
            && parts[0] == if pg { 16 } else { 8 }
            && parts
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(".")
                == value,
        "select an exact PostgreSQL 16.x or Valkey 8.x.y release"
    );
    Ok(parts)
}

fn command(args: &[&str]) -> Command {
    let mut cmd = Command::new("docker");
    cmd.env_remove("DOCKER_CONTEXT")
        .args(["--host", "unix:///var/run/docker.sock"])
        .args(args)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped());
    cmd
}

// Avoid interpolating Docker output into errors. Some commands run against
// operator-controlled data and PostgreSQL errors can include SQL literals.
async fn run(command: &mut Command, input: Option<&str>) -> Result<String> {
    timeout(Duration::from_secs(180), async {
        if input.is_some() {
            command.stdin(Stdio::piped());
        }
        let mut child = command.spawn().context("docker CLI is required")?;
        if let Some(sql) = input {
            child
                .stdin
                .take()
                .context("missing Docker stdin")?
                .write_all(sql.as_bytes())
                .await?;
        }
        let output = child.wait_with_output().await?;
        ensure!(output.status.success(), "Docker operation failed");
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    })
    .await
    .context("Docker operation timed out")?
}

async fn docker(args: &[&str]) -> Result<String> {
    run(&mut command(args), None).await
}

impl Engine {
    pub fn validate(template: &ServiceTemplate) -> Result<()> {
        match template {
            ServiceTemplate::Postgres { version } => {
                version_parts(version, true)?;
            }
            ServiceTemplate::Valkey { version } => {
                version_parts(version, false)?;
            }
            _ => bail!("only PostgreSQL and Valkey can be provisioned"),
        }
        Ok(())
    }

    pub fn new(id: Uuid, template: &ServiceTemplate, password: String) -> Result<Self> {
        Self::validate(template)?;
        ensure!(
            password.len() == 64 && password.bytes().all(|v| v.is_ascii_hexdigit()),
            "invalid service password"
        );
        let (image, tag) = template.image_tag();
        Ok(Self {
            id,
            pg: matches!(template, ServiceTemplate::Postgres { .. }),
            image: format!("{image}:{tag}-alpine"),
            password,
        })
    }

    pub fn upgrade(&self, from: &ServiceTemplate, version: String) -> Result<ServiceTemplate> {
        ensure!(
            version_parts(&version, self.pg)? > version_parts(&from.image_tag().1, self.pg)?,
            "upgrade must increase the version in the same major line"
        );
        Ok(if self.pg {
            ServiceTemplate::Postgres { version }
        } else {
            ServiceTemplate::Valkey { version }
        })
    }

    pub fn postgres(&self) -> bool {
        self.pg
    }
    pub fn key(&self) -> &'static str {
        if self.pg {
            "DATABASE_URL"
        } else {
            "REDIS_URL"
        }
    }
    pub fn volume(id: Uuid) -> String {
        format!("kaien-data-{}", id.simple())
    }
    pub fn network(&self) -> String {
        format!("kaien-net-{}", self.id.simple())
    }
    fn name(&self) -> String {
        format!("kaien-svc-{}", self.id.simple())
    }
    fn label(&self) -> String {
        format!("kaien.service={}", self.id)
    }
    fn mount(&self) -> String {
        let target = if self.pg {
            "/var/lib/postgresql/data"
        } else {
            "/data"
        };
        format!(
            "type=volume,source={},target={target}",
            Self::volume(self.id)
        )
    }
    pub fn url(&self) -> String {
        if self.pg {
            format!(
                "postgresql://kaien:{}@{}.internal:5432/kaien",
                self.password,
                self.name()
            )
        } else {
            format!(
                "redis://default:{}@{}.internal:6379/0",
                self.password,
                self.name()
            )
        }
    }

    // Names come from the service UUID. Require ownership labels before
    // touching an existing resource, including resources left after a crash.
    pub async fn prepare(&self, initialized: bool) -> Result<()> {
        let volume = Self::volume(self.id);
        let network = self.network();
        let label = self.label();
        if docker(&["network", "inspect", "--format", "{{.Id}}", &network])
            .await
            .is_err()
        {
            docker(&[
                "network",
                "create",
                "--internal",
                "--label",
                &label,
                &network,
            ])
            .await
            .context("cannot create private service network")?;
        }
        ensure!(
            docker(&[
                "network",
                "inspect",
                "--format",
                r#"{{index .Labels "kaien.service"}} {{.Internal}}"#,
                &network
            ])
            .await?
                == format!("{} true", self.id),
            "unsafe or unrelated service network"
        );
        // An imported controller backup can refer to an absent volume.
        // Never start a fresh empty database in place of that lost data.
        if !initialized {
            docker(&["volume", "create", "--label", &label, &volume])
                .await
                .context("cannot create service volume")?;
        }
        ensure!(
            docker(&[
                "volume",
                "inspect",
                "--format",
                r#"{{index .Labels "kaien.service"}}"#,
                &volume
            ])
            .await?
                == self.id.to_string(),
            "unrelated service volume"
        );
        Ok(())
    }

    async fn container(&self) -> Result<Option<(String, bool)>> {
        let filter = format!("name=^/{}$", self.name());
        let id = docker(&["ps", "-aq", "--no-trunc", "--filter", &filter])
            .await
            .context("cannot inspect Docker containers")?;
        if id.is_empty() {
            return Ok(None);
        }
        let status = docker(&[
            "inspect",
            "--type",
            "container",
            "--format",
            r#"{{index .Config.Labels "kaien.service"}} {{.State.Running}}"#,
            &id,
        ])
        .await?;
        ensure!(
            status.split_whitespace().next() == Some(&self.id.to_string()),
            "refusing unrelated service container"
        );
        Ok(Some((id, status.ends_with(" true"))))
    }

    pub async fn start(&self, initialized: bool) -> Result<()> {
        self.prepare(initialized).await?;
        let name = self.name();
        if let Some((id, running)) = self.container().await? {
            if !running {
                docker(&["start", &id]).await?;
            }
        } else {
            let mut cmd = command(&[
                "run",
                "-d",
                "--name",
                &name,
                "--restart",
                "unless-stopped",
                "--network",
                &self.network(),
                "--network-alias",
                &format!("{name}.internal"),
                "--label",
                &self.label(),
                "--mount",
                &self.mount(),
            ]);
            if self.pg {
                // Bootstrap admin password stays in Docker metadata on the
                // trusted host. The app only ever gets the kaien login role.
                cmd.env("POSTGRES_PASSWORD", Uuid::new_v4().simple().to_string())
                    .args([
                        "--env",
                        "POSTGRES_PASSWORD",
                        "--env",
                        "POSTGRES_DB=kaien",
                        &self.image,
                    ]);
            } else {
                // Pass the secret via process environment, never command-line
                // arguments. Use the image's unprivileged user and read the
                // configuration on stdin. The app cannot administer Valkey.
                cmd.env("KAIEN_PASSWORD",&self.password).env("KAIEN_BACKUP_PASSWORD",Uuid::new_v4().simple().to_string())
                   .args(["--env","KAIEN_PASSWORD","--env","KAIEN_BACKUP_PASSWORD","--user","valkey","--entrypoint","/bin/sh",&self.image,"-ec",
                       "exec valkey-server - <<END\nuser default on >$KAIEN_PASSWORD ~* &* +@all -@admin -@dangerous +select +ping\nuser snapshot on >$KAIEN_BACKUP_PASSWORD +save\ndir /data\ndbfilename dump.rdb\nsave 60 1\nEND"]);
            }
            run(&mut cmd, None)
                .await
                .context("cannot start managed database, verify Docker and the selected image")?;
        }
        for _ in 0..60 {
            if self.pg {
                if docker(&[
                    "exec",
                    &name,
                    "pg_isready",
                    "-h",
                    "127.0.0.1",
                    "-U",
                    "postgres",
                    "-d",
                    "kaien",
                ])
                .await
                .is_ok()
                {
                    let sql=format!("DO $$ BEGIN IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname='kaien') THEN CREATE ROLE kaien LOGIN; END IF; END $$;\nALTER ROLE kaien LOGIN PASSWORD '{}';\nGRANT CREATE ON SCHEMA public TO kaien;\n",self.password);
                    run(
                        &mut command(&[
                            "exec",
                            "-i",
                            "--user",
                            "postgres",
                            &name,
                            "psql",
                            "-X",
                            "-v",
                            "ON_ERROR_STOP=1",
                            "-U",
                            "postgres",
                            "-d",
                            "kaien",
                        ]),
                        Some(&sql),
                    )
                    .await
                    .context("failed to configure application role")?;
                    return Ok(());
                }
            } else if self.health().await.is_ok() {
                return Ok(());
            }
            sleep(Duration::from_millis(500)).await;
        }
        bail!("timed out waiting for the database to start")
    }

    fn pg_command(&self, tool: &str) -> Command {
        let mut cmd = command(&[
            "exec",
            "-i",
            "--env",
            "PGPASSWORD",
            &self.name(),
            tool,
            "-h",
            "127.0.0.1",
            "-U",
            "kaien",
            "-d",
            "kaien",
        ]);
        cmd.env("PGPASSWORD", &self.password);
        cmd
    }

    fn valkey(&self, operation: &str) -> Command {
        let mut cmd = command(&[
            "exec",
            "--env",
            "VALKEYCLI_AUTH",
            "--env",
            "REDISCLI_AUTH",
            &self.name(),
            "valkey-cli",
            "--raw",
            operation,
        ]);
        cmd.env("VALKEYCLI_AUTH", &self.password)
            .env("REDISCLI_AUTH", &self.password);
        cmd
    }

    pub async fn health(&self) -> Result<String> {
        let (id, running) = self.container().await?.context("service is stopped")?;
        ensure!(running, "service is stopped");
        let ok = if self.pg {
            run(
                self.pg_command("psql").args(["-XAt", "-c", "SELECT 1"]),
                None,
            )
            .await?
                == "1"
        } else {
            run(&mut self.valkey("PING"), None).await? == "PONG"
        };
        ensure!(ok, "authenticated service health check failed");
        Ok(id)
    }

    pub async fn stop(&self) -> Result<()> {
        if let Some((id, running)) = self.container().await? {
            if running {
                docker(&["stop", "--time", "60", &id]).await?;
            }
            docker(&["rm", &id]).await?;
        }
        Ok(())
    }

    pub async fn disconnect(&self, app: Uuid) -> Result<()> {
        let network = self.network();
        let ids = docker(&[
            "ps",
            "-q",
            "--filter",
            &format!("label=kaien.app={app}"),
            "--filter",
            &format!("network={network}"),
        ])
        .await?;
        for id in ids.lines() {
            docker(&["network", "disconnect", &network, id])
                .await
                .context("cannot revoke application network access")?;
        }
        Ok(())
    }

    pub async fn dump(&self) -> Result<Command> {
        if self.pg {
            let mut cmd = self.pg_command("pg_dump");
            cmd.args(["--format=custom", "--no-acl", "--no-owner"]);
            Ok(cmd)
        } else {
            ensure!(
                docker(&["exec",&self.name(),"sh","-ec",r#"VALKEYCLI_AUTH="$KAIEN_BACKUP_PASSWORD" REDISCLI_AUTH="$KAIEN_BACKUP_PASSWORD" valkey-cli --user snapshot --raw SAVE"#]).await? == "OK",
                "Valkey snapshot failed"
            );
            Ok(command(&["exec", &self.name(), "cat", "/data/dump.rdb"]))
        }
    }

    pub fn load(&self) -> Command {
        if self.pg {
            let mut cmd = self.pg_command("pg_restore");
            cmd.args([
                "--exit-on-error",
                "--single-transaction",
                "--no-acl",
                "--no-owner",
            ]);
            cmd
        } else {
            command(&["run","--rm","-i","--network","none","--mount",&self.mount(),
                "--user","valkey","--entrypoint","/bin/sh",&self.image,"-ec",
                "test ! -e /data/dump.rdb && cat > /data/restore.tmp && valkey-check-rdb /data/restore.tmp && mv /data/restore.tmp /data/dump.rdb"])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn valkey_url_supplies_the_default_acl_user() {
        let template = ServiceTemplate::Valkey {
            version: "8.0.2".into(),
        };
        let password = "a".repeat(64);
        let engine = Engine::new(Uuid::new_v4(), &template, password.clone()).unwrap();
        assert_eq!(
            engine.url(),
            format!(
                "redis://default:{password}@{}.internal:6379/0",
                engine.name()
            )
        );
    }

    #[test]
    fn only_supported_release_lines_are_allowed() {
        for s in [
            "latest",
            "16",
            "17.1",
            "16.5-alpine",
            "16.0\n",
            "16.+4",
            "16.05",
            "16.4@sha256:abc",
        ] {
            assert!(version_parts(s, true).is_err());
        }
        assert!(version_parts("16.6", true).is_ok());
        assert!(version_parts("8.0.2", false).is_ok());
        assert!(Engine::validate(&ServiceTemplate::Redis {
            version: "8.0.2".into()
        })
        .is_err());
        let from = ServiceTemplate::Postgres {
            version: "16.6".into(),
        };
        let pg = Engine::new(Uuid::new_v4(), &from, "a".repeat(64)).unwrap();
        assert!(pg.upgrade(&from, "16.7".into()).is_ok());
        assert!(pg.upgrade(&from, "16.5".into()).is_err());
        assert!(pg.upgrade(&from, "17.1".into()).is_err());
        assert_eq!(pg.key(), "DATABASE_URL");
        assert!(pg.url().contains("@kaien-svc-"));
    }
}
