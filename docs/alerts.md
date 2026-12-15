# Alerting

Off by default. Set one field in `kaien.toml`:

```toml
alert_webhook_url = "https://hooks.example.com/kaien"
```

kaien will `POST` a JSON payload to that URL when:

| Event | Fires when |
|---|---|
| `deploy_failed` | A deploy fails, for any app, local or remote |
| `cert_renewal_failed` | The daily ACME renewal sweep fails for a domain |
| `server_offline` | A remote server transitions from reachable to unreachable |
| `server_recovered` | That server becomes reachable again |
| `backup_failed` | The `kaien-backup` or `kaien-restore-drill` systemd unit fails (see [backups.md](backups.md)) — delivered separately, by reading `alert_webhook_url` out of the config file directly, since a failed backup run has no running kaien process to ask |

```json
{
  "at": "2026-08-22T09:14:02Z",
  "event": "deploy_failed",
  "app": "api",
  "domain": "api.example.com",
  "error": "remote deploy did not become healthy: health check failed after 10 attempts"
}
```

## Why this exists

Before this, kaien had no way to say anything was wrong except a person going
looking. That is exactly how 31 expired certificates ended up serving
production traffic: the renewal sweep had been failing silently, and nothing
noticed until someone checked.

## What this is not

**One POST per event. No retry, no queue, no delivery guarantee.** If the
webhook endpoint is down when an alert fires, that alert is lost — kaien does
not hold it and try again later.

That is a real gap for a genuinely broken instance: the moment you most need
an alert to arrive is plausibly also the moment your infrastructure is having
a bad day. Building a reliable delivery pipeline — retries, a dead-letter
queue, delivery confirmation — before anyone has used the unreliable one is
solving a problem that does not exist yet. If you rely on this, point it at
something itself built to receive alerts reliably (an on-call platform, not a
single Slack channel with no redundancy), and don't treat a missing alert as
proof nothing went wrong.

**Failures, not routine activity.** There is no `deploy_succeeded` or
`cert_renewed` event. A healthy instance should be quiet; this is for
learning about a broken one before a person stumbles onto it.

## Delivery

Fire-and-forget: sending an alert runs on its own task, so a slow or dead
webhook cannot add latency to the deploy, renewal sweep, or health poll that
is reporting the failure. A failure to *deliver* an alert is logged
(`tracing::warn!`) and otherwise swallowed — the caller's own failure is the
one that matters, and a broken webhook must never become a second, unrelated
reason for a deploy to fail.

10 second timeout per delivery attempt.
