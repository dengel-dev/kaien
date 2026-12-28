# Operations

## Upgrading

kaien is one binary. The upgrade is a replace and a restart — but you cannot overwrite a running executable:

```bash
# `cp` onto the running binary fails with "Text file busy".
# Worse, `systemctl restart` afterwards still reports success, so the
# deploy looks fine while the old binary is still running.
sudo cp kaien /usr/local/bin/kaien.new
sudo chmod 755 /usr/local/bin/kaien.new
sudo mv -f /usr/local/bin/kaien.new /usr/local/bin/kaien    # rename works
sha256sum /usr/local/bin/kaien                              # verify before restarting
sudo systemctl restart kaien
```

Always check the checksum between the install and the restart. It is the only step that distinguishes a real upgrade from a silent no-op.

Keep the previous binary:

```bash
sudo cp -p /usr/local/bin/kaien /usr/local/bin/kaien.bak-$(date +%Y%m%d)
```

Restarting drops all sessions and re-runs certificate renewal immediately.

## Backups

| Path | Why |
|---|---|
| `/etc/kaien/kaien.toml` | **Contains `encryption_key`.** Without it every stored environment variable is unrecoverable. |
| `/var/lib/kaien/kaien.db` | Apps, deploy history, encrypted env vars |
| `/var/lib/kaien/certs/` | Certificates and the ACME account |

The config is the one that matters. Certificates can be reissued and the database rebuilt by redeploying; the encryption key cannot be regenerated.

## Certificates

```bash
# What is on disk, and is it still valid?
for f in /var/lib/kaien/certs/*.pem; do
  printf '%-30s ' "$(basename "$f" .pem)"
  openssl x509 -in "$f" -noout -enddate -checkend 0 >/dev/null 2>&1 && echo valid || echo EXPIRED
done

# What is actually served for a name?
echo | openssl s_client -connect 127.0.0.1:443 -servername example.com 2>/dev/null \
  | openssl x509 -noout -subject -dates
```

The second command is the one that matters. A correct certificate on disk that is not being served looks identical to a healthy system from the filesystem alone.

Renewal runs on startup and every 24 hours. Failures appear as `Cert renewal failed for <domain>`.

**If renewals are failing:** check whether the domain is proxied through Cloudflare. HTTP-01 needs Let's Encrypt to reach *this* host; a proxied domain terminates at Cloudflare's edge and validation cannot succeed. Set `cloudflare_api_token` to switch to DNS-01.

**If certificates renew but browsers reject them:** check `acme_staging`. Staging certificates come from an untrusted root, and renewal succeeds happily.

## Logs

```bash
sudo journalctl -u kaien -f
sudo journalctl -u kaien --since "1 hour ago" | grep -iE "acme|cert|renew"
sudo journalctl -u kaien -p err --since today
```

Deployment logs are also in the database and visible in the UI and through `kaien apps logs`.

## Troubleshooting

**502 for a domain.** The route is missing or the upstream is gone. `kaien apps status <name>` shows whether a container is running. Note that host matching is exact: `example.com` and `www.example.com` are different routes and both need to be in `domain`.

**Admin UI unreachable, CLI works.** The CLI talks to loopback directly; the UI comes through the proxy. So the proxy or the route is at fault, not the API. Check that `domain` resolves to this host and that a certificate exists for it.

**Deploy hangs.** Almost always the health check. `kaien apps logs <name>` shows the attempts. A path that returns non-2xx, or an app slower to start than `interval_secs * retries`, produces exactly this.

**Containers accumulating.** During a deploy, both revisions may serve internal DNS requests until the old one drains. After draining, check the running container against the current signed receipt. At startup the controller warns about managed containers with a known local app ID missing from that app's current inventory. A failed deployment can leave the earlier revision serving. Confirm ownership and traffic before removing any container. Check agent hosts separately.

**"Text file busy" on upgrade.** See above. The `mv` form works.

## Health

```bash
curl -s localhost:3900/api/system/health
systemctl is-active kaien
docker ps --filter label=kaien.managed=true
```

`/api/system/health` needs no authentication and is the right endpoint for an external monitor.
