# Fleet deployment

Full detail in [docs/fleet.md](../../docs/fleet.md). The short version:

## On the remote host

```bash
export AGENT_TOKEN="$(openssl rand -hex 32)"   # 32 chars minimum, enforced
kaien-agent                                     # binds 127.0.0.1:7700
```

The agent **refuses to start** unencrypted on a public interface. Either tunnel to it, or give it TLS:

```bash
export AGENT_BIND_ADDR=0.0.0.0
export AGENT_TLS_CERT=/etc/kaien-agent/cert.pem
export AGENT_TLS_KEY=/etc/kaien-agent/key.pem
export AGENT_TLS_CLIENT_CA=/etc/kaien-agent/client-ca.pem   # require client certs
```

With a client CA configured, a stolen token alone will not reach the Docker socket.

## On the control node

```bash
kaien server add frankfurt-1 10.0.0.5 https://10.0.0.5:7700 "$AGENT_TOKEN"
kaien apps deploy eu-api
```

## Note

Remote deploys use a prebuilt image — the agent does not build from git. Push to a registry first.
