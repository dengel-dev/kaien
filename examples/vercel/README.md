# Review a Vercel project locally

Use a build of Kaien with the migration command. From the repository root, try

```sh
kaien migrate vercel --analyze examples/vercel/next
kaien migrate vercel --analyze --json examples/vercel/monorepo/apps/web
kaien migrate vercel --analyze examples/vercel/unsupported
```

For your own project, pass the app directory containing its package.json. Select
one app in a workspace at a time. The scan does not run build scripts, contact a
provider, read .env files, change DNS or write to the checkout. It respects ignore
files in the selected directory. Choose a real directory without symlink components.

The first sample should report Next.js, the standard build, the expected .next
directory and the variable name GREETING. The last sample requires decisions
about scheduled tasks and storage. Review the findings before taking any action.

| Finding | What to do |
| --- | --- |
| supported | Check the detected source layout against the application. Runtime verification is separate. |
| manual | Review the named file. Inspect custom commands and environment requirements locally. |
| blocked | Resolve the listed dependency, malformed input or incomplete scan first. |

JSON schema 1 includes an advisory flag, the partial scan flag, framework,
build, output, variable names and sorted findings. A successful command means
the report was produced. Check for blocked findings and partial scans separately.
Variable discovery uses source patterns and can miss dynamic references. Output
directories are conventional defaults. Check runtime overrides yourself.

## Reproduce the examples

Run the offline checks using a locally built binary, then optionally build and
serve copies on loopback with Node, npm and Python 3.

```sh
python3 scripts/test-vercel.py target/debug/kaien
python3 scripts/test-vercel.py target/debug/kaien --native
```

The optional run downloads dependencies and executes the included examples in
temporary directories. It needs no provider credentials. Use only these reviewed
examples on an isolated development machine. Direct dependencies are pinned. Catalog fixtures have package-lock.json and
use npm ci. The Nuxt compatibility fixture resolves its transitive packages
at installation and awaits a compatible upstream fix for a high-severity
tar advisory in its build dependency chain before catalog qualification.

| Directory | Pinned example | Verified behavior |
| --- | --- | --- |
| next | Next.js 16.5.3 | Server-rendered page, runtime GREETING, /hello/kaien and public asset |
| sveltekit | SvelteKit 3.5.3, adapter-node 6.0.7, Vite 8.3.7 | Node server, page and static asset |
| astro | Astro 7.5.3 | Static page and public asset |
| monorepo/apps/web | Vite 7.3.8 | Selected workspace app and public asset |
| nuxt | Nuxt 4.7.1 | Nitro server, page and public asset |
| unsupported | Cron and @vercel/blob | Analyzer blocks the plan. No build. |

These are fixture versions, not a guarantee for every version or plugin.
The Docker acceptance runner supports all five examples with their included
Dockerfiles. The catalog qualification selects the four locked examples and
checks the pinned Node base image; use --only to select individual aliases. The Next.js example was also checked with
Railpack after removing its Dockerfile. Both paths test Kaien's private
authenticated preview, including the example redirect, rewrite and header.
Other Railpack combinations, custom adapters and application-specific
integrations require their own acceptance tests.

The translated entries in expected.json define the next HTTP tests. The native
server checks do not apply vercel.json rules. A native pass does not qualify a
Kaien preview or establish Vercel compatibility.

## Translation plan

The JSON report includes a `translation` object with ordered redirects,
rewrites and supported constant headers, URL options and preview environment
scope. Review each rule before applying it. Literal local paths are supported.
Dynamic patterns, external destinations and unsupported header values are
blocked and omitted from the plan. Resolve them before creating a preview.
The report never copies environment values. Supply preview values through
the controller's secret input mechanism. URL options require verification against
the running application. The preview runtime applies supported rules to its
private route. Verify application behavior on the actual preview before relying
on a translation. Supported constant headers are X-Content-Type-Options: nosniff,
X-Frame-Options: DENY or SAMEORIGIN, and X-Robots-Tag: noindex. Middleware
and custom build commands require review and prevent preview creation.
`cleanUrls` redirects .html paths to extensionless paths. The app server
must serve those paths itself. Check `trailingSlash` behavior on the app.
Public build-time variables such as `NEXT_PUBLIC_*` and custom
`import.meta.env` values need a separate build configuration. The analyzer
blocks recognized source patterns. Dynamic references may escape detection.
Cron jobs, functions configuration and Vercel storage integrations
need separate migration work. Preview support does not cover Vercel's
managed services, production DNS, automatic promotion or data migration.


## Create a reviewed private preview

On an isolated controller with web preview TLS configured as described in
[previews](../../docs/previews.md), commit one of these examples to a trusted
Git repository. Configure a dedicated source outside that repository.

```toml
[preview_sources.vercel_example]
repository = "/srv/reviewed/example"
branch = "main"
migration = "none"
ttl_seconds = 1800
web_port = 8080
vercel = true
# For Next.js, provision a separate private preview-only file containing
# GREETING=winter. Omit this option if the report lists no required variables.
# preview_env_file = "/etc/kaien/preview/example.env"
```

The environment file must be a regular operator-managed file with mode 0600.
Use synthetic preview values and keep the file outside the source repository.
Kaien reviews required variable names and binds the plan to the selected commit
and inputs. It refuses to build if the commit or inputs change after review.
The Dockerfiles supplied with these examples choose a native self-hosted build.
Other projects require their own compatible Dockerfile or Railpack build.
The Next.js example also works through Railpack without its Dockerfile.

```sh
kaien migrate vercel --preview --source vercel_example --commit "$REVIEWED_SHA"
```

Review the report and confirm. In Previews, open the resulting authenticated
web link. The translated example routes are /old (307 redirect), /welcome
(internal rewrite), and the root response includes X-Robots-Tag: noindex.

In `kaien tui`, press **P**, then **c** or **g**, choose the configured Vercel
source and enter the reviewed full SHA. Inspect the migration plan and its
findings before typing `yes` to create the private preview. Press **Esc** to
cancel a review, and review again if the controller reports changed inputs.

### Independent operator walkthrough

1. Copy the example to a disposable Git repository and commit it on the branch
   configured above. Have a second operator review the commit and record its
   full SHA. Keep the controller and preview wildcard TLS listener isolated.
2. Sign in to the dashboard, open Private previews, choose the configured
   source and paste the reviewed SHA. Select Review Vercel migration. Check the
   framework, builder, variables, findings and routing translation.
3. If inputs are missing or a finding needs review, stop. The create button
   remains disabled. Have the operator resolve the issue outside the checkout,
   then review again. Changing the source revision or private inputs invalidates
   the previous plan.
4. Confirm and create preview only after reviewing the ready plan. Open the
   web preview in its new tab. Check the page and asset, /old, /welcome and
   the response header. The URL requires a signed-in session and expires.
5. On a stale-plan error, review again before retrying. Check the current
   preview before retrying an interrupted build. Discard the preview when
   finished. Web previews cannot be promoted to staging.

For a reproducible Chromium walkthrough of the real panel and controller plan
and stale-plan rejection, build the UI with `make build-ui`, install Python
Playwright and Chromium, then run

```sh
cargo test -p kaien-api browser_migration -- --ignored --nocapture
```

Set `KAIEN_TEST_CHROMIUM` to a Chromium executable if needed. The browser test
uses a synthetic successful build response and an isolated TLS preview listener.
Use the Linux acceptance test below for actual image builds and routing.

On a disposable Linux host with Docker, BuildKit, Python 3 and python3-argon2,
run the acceptance script against the candidate binary.

```sh
KAIEN_TEST_DISPOSABLE=1 python3 scripts/accept-vercel.py /path/to/kaien
# Exercise a Next.js project without a Dockerfile as well.
KAIEN_TEST_DISPOSABLE=1 python3 scripts/accept-vercel.py /path/to/kaien --railpack-next
```

### Record the real Next.js migration path

On a disposable Linux node with Docker, Railpack 0.46.1 and a dedicated
BuildKit socket, use the same release binary you intend to verify. Run the
fixture as root with Python Argon2 installed and the following environment
(adjust the BuildKit socket path to your existing isolated builder):

```sh
KAIEN_TEST_DISPOSABLE=1 KAIEN_BUILDKIT_HOST=unix:///run/buildkit/buildkitd.sock \
  python3 scripts/accept-vercel.py /path/to/kaien --railpack-next \
  --browser-dir /tmp/kaien-vercel-browser
```

Run Chromium on a separate machine or in a Linux network namespace with a
stable loopback interface. Creating the Docker preview bridge can interrupt
an in-flight Chromium request with `ERR_NETWORK_CHANGED` when the browser
shares the daemon's network namespace. If that happens, refresh the list of
private previews and check the source and full commit before trying again.
The controller may already have completed the build.

Forward the fixture's loopback ports 18443 and 18444 to the trusted browser
operator's machine. After the fixture prints `WAIT browser migration handoff`,
pipe its private `ready.json` to `python3 scripts/test-vercel-live-browser.py
/path/to/recording` on that machine with Python Playwright and Chromium
installed. Keep the synthetic password on the trusted connection. Copy the
recording's `browser-passed` file to the fixture's handoff directory. The
fixture checks that the real controller created the reviewed commit, repeats
its CLI and HTTPS checks, and removes the preview. The recording includes the
reviewed plan, authenticated Next.js page, asset, redirect and rewrite.
