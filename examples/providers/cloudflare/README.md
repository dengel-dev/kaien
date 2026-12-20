# Cloudflare Workers preview experiment

This opt-in experiment in the Kaien Web panel uses Cloudflare's dedicated
[Worker Previews](https://developers.cloudflare.com/workers/previews/) API.
It targets one operator-selected disposable test Worker and one named Preview.
Two bundled JavaScript modules, [v1](worker-v1.mjs) and [v2](worker-v2.mjs),
serve distinguishable stateless responses. The panel reviews each module's
SHA-256 before uploading it. No build tool, bindings or production deployment
is part of this test. Cloudflare Preview URLs are public unless protected by
Cloudflare Access. Use synthetic data only.

## Configure

In the operator's approved Cloudflare account, create a dedicated test
Worker with no production routes, secrets, Preview base config or bindings.
Record its immutable Worker ID (32 lowercase hex characters) and the
account's existing workers.dev subdomain. Enable Preview URLs for this
Worker in Cloudflare's Domains settings. Kaien refuses deployment while
this setting is disabled. Create a separate API token with
`Individual Workers Editor` for only that test Worker, where available.
Check that it can read the Worker and create, inspect, deploy and delete its
Previews. If this permission is unavailable, obtain separate approval for a
test-account-only Workers Scripts Write token. Store the token in an absolute
owner-only regular file (mode 0600) on the controller. Never reuse the ACME
DNS token or enter a Cloudflare token in the browser.

Use the following optional section in the operator-owned `kaien.toml`.
Replace the sample identifiers and generate a unique 32-character hexadecimal
owner tag (for example with `openssl rand -hex 16`). Choose a previously unused
`kaien-` prefixed Preview name. Keep the parent Worker name and Preview slug
combined within the DNS label limit of 63 characters.

```toml
[cloudflare_preview]
account_id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
worker_id = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
account_subdomain = "example"
preview_name = "kaien-demo"
owner_tag = "dddddddddddddddddddddddddddddddd"
token_file = "/etc/kaien/cloudflare-preview.token"
```

Restart the approved test controller. The experiment appears at the bottom
of **Previews** when configured. The token remains on the controller and the
parent Worker is referenced only by immutable ID. A remote Preview with a
different ownership tag is refused. Creating the Preview ignores the
parent's Preview base config and the deployments send an empty bindings list.

## Exercise from the panel

1. Review the Worker name, Preview name and the `v1` digest, then confirm the
   deployment. Record the provider-reported Preview and deployment IDs.
2. Open the provider-confirmed workers.dev Preview URL and check for the
   exact text `Kaien Cloudflare preview v1` over HTTPS. Record public
   reachability and the `X-Robots-Tag: noindex` header separately from the API
   result. An absent expected URL is a status to investigate, not proof of
   reachability.
3. Select `v2`, review and confirm. Verify a new deployment ID and the new
   response on the same Preview URL. A repeat of the same reviewed module
   uses the existing deployment only when the provider's recorded tag and
   retrieved module bytes match. Refresh after an interrupted request
   to recover the provider's state before resubmitting.
4. Confirm removal of the exact experiment-owned Preview. Refresh its
   provider status; confirm the Preview and both deployment URLs are gone.
   Record any partial cleanup and check that the parent Worker's production
   configuration and other resources have not changed.
5. In the approved test account, revoke the temporary test token and remove
   the dedicated test Worker only when no longer needed. Record remaining
   Preview/Worker inventory and any actual usage charge.

The [private 0.13 qualification report](../qualification-013.md) records
the live two-version panel test, public HTTPS verification and teardown.
The provider API is beta. This experiment is limited to the shipped synthetic
modules. Framework builds, arbitrary code uploads, credentials/bindings,
custom domains, Durable Objects, cron and production routing remain separate
work. The reported deployment ID and verified module digest identify the
provider result; actual HTTPS acceptance is the live experiment's independent
verification step.

## Local checks

Build the UI and run the real panel interaction fixture against a local
simulated provider (Python Playwright and a Chromium executable required):

```bash
(cd ui && npm ci && npm run build)
cargo test -p kaien-api cloudflare_preview --lib
python3 scripts/test-cloudflare-preview-browser.py
```

The Rust tests simulate the Cloudflare API, including ownership, source
identity, stale state, authentication, and error redaction. The browser
test verifies explicit review, update and removal. Neither test sends a
request to Cloudflare; use the approved-account procedure above for live
qualification.

References: [create Preview](https://developers.cloudflare.com/api/workers/previews/methods/create/),
[create Preview deployment](https://developers.cloudflare.com/api/workers/previews/deployments/methods/create/),
[delete Preview](https://developers.cloudflare.com/api/previews/methods/delete/).
