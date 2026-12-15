# Node API

## Secrets

Never in `kaien.yaml` — it is in your repository.

```bash
kaien env set api DATABASE_URL="postgres://api:...@postgres:5432/api"
kaien env set api JWT_SECRET="$(openssl rand -hex 32)"
kaien env list api          # keys only
```

Values are AES-GCM encrypted under the instance's `encryption_key` and injected at container start.

## A managed database

```bash
kaien services create postgres postgres
```

It joins the `kaien` network, so `postgres:5432` resolves from the app container — that is what the network alias is for.

## Deploy on push

`auto_deploy: true` gives the app a webhook:

```
POST https://<admin-domain>/webhooks/deploy/<app-id>
Authorization: Bearer <deploy_token>
```

Both come from `kaien apps status api`. The token triggers a build; treat it as a credential.

## Readiness

```js
app.get('/healthz', async (req, res) => {
  try {
    await db.query('SELECT 1');       // the dependency that actually matters
    res.status(200).send('ok');
  } catch {
    res.status(503).send('not ready');
  }
});
```

Returning 200 unconditionally makes the health check decorative: kaien will switch traffic to a container that cannot serve.
