//! Agent configuration.
//!
//! The agent is a Docker control plane: it receives decrypted application
//! secrets and can stop and remove containers. Its defaults are therefore
//! deliberately restrictive — private bind address, TLS required — and opening
//! it up has to be a conscious act rather than the path of least resistance.

use anyhow::{bail, Context, Result};
use std::path::PathBuf;

pub struct AgentConfig {
    pub agent_token: String,
    pub bind_addr: String,
    /// Interface used for ephemeral application ports returned to the
    /// controller. Never defaults to all interfaces, which would bypass the
    /// HTTPS proxy and expose containers directly.
    pub publish_addr: String,
    pub port: u16,
    pub tls: TlsConfig,
    /// Restrict container operations to containers kaien manages.
    pub restrict_to_managed: bool,
}

pub enum TlsConfig {
    /// Serve HTTPS, optionally requiring a client certificate.
    Enabled {
        cert_path: PathBuf,
        key_path: PathBuf,
        /// When set, clients must present a certificate signed by this CA.
        client_ca_path: Option<PathBuf>,
    },
    /// Plaintext. Only permitted on a loopback bind.
    Disabled,
}

impl TlsConfig {
    fn from_paths(
        cert: Option<PathBuf>,
        key: Option<PathBuf>,
        client_ca: Option<PathBuf>,
    ) -> Result<Self> {
        match (cert, key, client_ca) {
            (Some(cert_path), Some(key_path), client_ca_path) => Ok(Self::Enabled {
                cert_path,
                key_path,
                client_ca_path,
            }),
            (None, None, None) => Ok(Self::Disabled),
            (_, _, Some(_)) => {
                bail!("AGENT_TLS_CLIENT_CA requires AGENT_TLS_CERT and AGENT_TLS_KEY")
            }
            _ => bail!("AGENT_TLS_CERT and AGENT_TLS_KEY must be set together"),
        }
    }
}

impl AgentConfig {
    pub fn from_env() -> Result<Self> {
        let agent_token = std::env::var("AGENT_TOKEN")
            .context("AGENT_TOKEN must be set — the agent controls Docker and must not run open")?;

        if agent_token.len() < 32 {
            bail!(
                "AGENT_TOKEN is {} characters; use at least 32. It is the only thing standing \
                 between the network and a Docker daemon.",
                agent_token.len()
            );
        }

        // Loopback by default. The previous default of 0.0.0.0 published a
        // Docker control plane on every interface of the host.
        let bind_addr = std::env::var("AGENT_BIND_ADDR").unwrap_or_else(|_| "127.0.0.1".into());
        let publish_addr =
            std::env::var("AGENT_PUBLISH_ADDR").unwrap_or_else(|_| bind_addr.clone());
        let port = std::env::var("AGENT_PORT")
            .or_else(|_| std::env::var("PORT"))
            .unwrap_or_else(|_| "7700".into())
            .parse()
            .context("AGENT_PORT must be a number")?;

        let tls = TlsConfig::from_paths(
            std::env::var_os("AGENT_TLS_CERT").map(PathBuf::from),
            std::env::var_os("AGENT_TLS_KEY").map(PathBuf::from),
            std::env::var_os("AGENT_TLS_CLIENT_CA").map(PathBuf::from),
        )?;

        let config = Self {
            agent_token,
            bind_addr,
            publish_addr,
            port,
            tls,
            restrict_to_managed: std::env::var("AGENT_ALLOW_UNMANAGED_CONTAINERS")
                .map(|v| v != "true")
                .unwrap_or(true),
        };
        config.validate()?;
        Ok(config)
    }

    /// Refuse the combinations that are unsafe rather than merely unusual.
    fn validate(&self) -> Result<()> {
        let is_loopback = self
            .bind_addr
            .parse::<std::net::IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false);

        let publish_ip = self
            .publish_addr
            .parse::<std::net::IpAddr>()
            .context("AGENT_PUBLISH_ADDR must be an IP address")?;
        if publish_ip.is_unspecified() {
            bail!(
                "AGENT_PUBLISH_ADDR may not be 0.0.0.0 or ::; that would expose application \
                 ports directly on every interface and bypass Kaien's HTTPS proxy"
            );
        }

        if matches!(self.tls, TlsConfig::Disabled) && !is_loopback {
            bail!(
                "refusing to serve plaintext HTTP on {}.\n\n\
                 The agent receives decrypted application secrets and accepts a bearer token, \
                 both of which would cross the network in the clear, and it can stop and remove \
                 containers.\n\n\
                 Either set AGENT_TLS_CERT and AGENT_TLS_KEY, or bind to 127.0.0.1 and reach it \
                 through an SSH tunnel or WireGuard.",
                self.bind_addr
            );
        }
        Ok(())
    }

    pub fn describe(&self) -> String {
        let transport = match &self.tls {
            TlsConfig::Enabled {
                client_ca_path: Some(_),
                ..
            } => "HTTPS with required client certificates (mTLS)",
            TlsConfig::Enabled { .. } => "HTTPS",
            TlsConfig::Disabled => "plaintext HTTP (loopback only)",
        };
        format!(
            "{}:{} over {}; application ports on {}; container operations {}",
            self.bind_addr,
            self.port,
            transport,
            self.publish_addr,
            if self.restrict_to_managed {
                "restricted to kaien-managed containers"
            } else {
                "UNRESTRICTED — any container on this host"
            }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_ca_never_falls_back_to_plaintext() {
        for cert in [None, Some("server.crt".into())] {
            for key in [None, Some("server.key".into())] {
                let ready = cert.is_some() && key.is_some();
                let result = TlsConfig::from_paths(cert.clone(), key, Some("ca.crt".into()));
                if ready {
                    assert!(matches!(
                        result,
                        Ok(TlsConfig::Enabled {
                            client_ca_path: Some(_),
                            ..
                        })
                    ));
                } else {
                    assert!(result
                        .err()
                        .unwrap()
                        .to_string()
                        .contains("AGENT_TLS_CLIENT_CA"));
                }
            }
        }
        assert!(matches!(
            TlsConfig::from_paths(None, None, None),
            Ok(TlsConfig::Disabled)
        ));
    }

    fn base(bind: &str, tls: TlsConfig) -> AgentConfig {
        AgentConfig {
            agent_token: "x".repeat(32),
            bind_addr: bind.into(),
            publish_addr: if bind == "0.0.0.0" || bind == "::" {
                "10.0.0.5".into()
            } else {
                bind.into()
            },
            port: 7700,
            tls,
            restrict_to_managed: true,
        }
    }

    /// The combination that made this issue: a Docker control plane, in the
    /// clear, on every interface.
    #[test]
    fn plaintext_on_a_public_interface_is_refused() {
        let err = base("0.0.0.0", TlsConfig::Disabled).validate().unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("refusing to serve plaintext"), "{msg}");
        assert!(
            msg.contains("AGENT_TLS_CERT"),
            "error must give the fix: {msg}"
        );

        assert!(base("10.0.0.5", TlsConfig::Disabled).validate().is_err());
        assert!(base("::", TlsConfig::Disabled).validate().is_err());
    }

    #[test]
    fn plaintext_on_loopback_is_allowed() {
        // Reachable only through a tunnel the operator already trusts.
        assert!(base("127.0.0.1", TlsConfig::Disabled).validate().is_ok());
        assert!(base("::1", TlsConfig::Disabled).validate().is_ok());
    }

    #[test]
    fn tls_permits_a_public_bind() {
        let tls = TlsConfig::Enabled {
            cert_path: "/tmp/cert.pem".into(),
            key_path: "/tmp/key.pem".into(),
            client_ca_path: None,
        };
        assert!(base("0.0.0.0", tls).validate().is_ok());
    }

    #[test]
    fn publishing_on_every_interface_is_refused_even_with_tls() {
        let mut config = base(
            "0.0.0.0",
            TlsConfig::Enabled {
                cert_path: "/tmp/cert.pem".into(),
                key_path: "/tmp/key.pem".into(),
                client_ca_path: None,
            },
        );
        config.publish_addr = "0.0.0.0".into();
        assert!(config.validate().is_err());
    }

    #[test]
    fn describe_names_the_actual_posture() {
        let mtls = base(
            "0.0.0.0",
            TlsConfig::Enabled {
                cert_path: "/c".into(),
                key_path: "/k".into(),
                client_ca_path: Some("/ca".into()),
            },
        );
        assert!(mtls.describe().contains("mTLS"));

        let mut loose = base("127.0.0.1", TlsConfig::Disabled);
        loose.restrict_to_managed = false;
        // An operator who opts out should see it stated plainly at startup.
        assert!(loose.describe().contains("UNRESTRICTED"));
    }
}
