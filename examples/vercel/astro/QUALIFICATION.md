# Astro candidate qualification

From the repository root, with a locally built Kaien binary:

```sh
kaien migrate vercel --analyze --json examples/vercel/astro
docker build -t kaien-vercel-astro:local examples/vercel/astro
docker run --rm --name kaien-vercel-astro-test -p 127.0.0.1:18080:8080 kaien-vercel-astro:local
```

In another terminal, check the native server:

```sh
curl --fail http://127.0.0.1:18080/
curl --fail http://127.0.0.1:18080/verified.txt
```

Expect preview-astro and asset-astro respectively. Stop the foreground
container with Ctrl-C. The build downloads pinned dependencies from npm.
For Next.js, GREETING is optional for the native server. Supply a synthetic
preview value when the analyzer requires it.

For live qualification, copy this app directory to a disposable reviewed Git
repository. Configure a dedicated preview_sources.vercel-astro source with
vercel = true, web_port = 8080 and migration = "none" as described in
examples/vercel/README.md. Supply any required values from a private operator
file. Set REVIEWED_SHA to the full reviewed commit and run

```sh
kaien migrate vercel --preview --source vercel-astro --commit "$REVIEWED_SHA"
```

Review and confirm the private preview. Check the page and asset, /old redirect,
 /welcome rewrite and X-Robots-Tag: noindex. Check /hello/kaien for Next.js.
Discard the preview after testing. Record the exact revision and evidence before
marking the catalog entry verified.

## Dependency audit

The pinned Astro 7.5.3 lock has four moderate transitive findings in the
public npm audit at preparation time. Review a fresh audit before deployment.
