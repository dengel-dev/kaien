# Deploy from the Web UI and TUI

On 18 December 2026 we used the signed Kaien 0.10.0 Bookworm release on a
fresh Debian 12.15 arm64 VM. We deployed two copies of the same nginx Score
workload. Each interface had to show a successful deployment and verify its
own signed receipt. Both passed.

| Interface | Route on the test VM | HTTPS | Evidence |
| --- | --- | --- | --- |
| Web UI | `web-accept.localhost` | 200 | [Web receipt and probe](media/0.10.0/operators/web.json) |
| TUI | `tui-accept.localhost` | 200 | [TUI receipt and probe](media/0.10.0/operators/tui.json) |

The host pinned the guest's TLS public key and reached both routes through
an SSH tunnel. The VM has been deleted. For public DNS and certificate
timings, see the [separate VPS runs](cold-start.md).

## Web UI

Playwright signed in to the dashboard in Chrome, chose **Create app** and
**Standalone Score image**, and uploaded [web.yaml](../scripts/accept-operators/web.yaml).
It reviewed the route and image, clicked **Publish app**, opened **View
receipt** and clicked **Verify signature**. The receipt ID on screen matched
the one returned by the CLI.

<img src="media/0.10.0/operators/web-verified.svg" alt="Web deployment history showing Success and Signature verified for the web-accept receipt">

[See the plan and publication screens](#dashboard-screens).

## TUI

In a 132 by 40 tmux terminal, the test started `kaien tui`, pressed **D**
then **f**, entered the path to [tui.yaml](../scripts/accept-operators/tui.yaml)
and pressed **Enter** to review. It checked the nginx image and route, pressed
**a** and typed `yes`. After deployment, it pressed **3** to inspect the receipt,
**v** to verify its ID and **2** to check deployment history.

[Review the plan](media/0.10.0/operators/tui-plan.txt),
[see the verification result](media/0.10.0/operators/tui-verified.txt)
or [inspect deployment history](media/0.10.0/operators/tui-history.txt).

## Check the evidence offline

From the repository root, use Python 3.11 or later with `cryptography`
installed. The checksum list covers the scripts, Score files, screenshots,
terminal captures and JSON reports. Each SVG embeds an original PNG. The verifier checks the
embedded PNG hashes and the Ed25519 signatures and rejects a modified payload.

```sh
shasum -a 256 -c docs/media/0.10.0/operators/SHA256SUMS
python3 -B scripts/accept-operators/verify.py docs/media/0.10.0/operators
```

Both apps served the same nginx welcome page. To distinguish them, the
[observer](../scripts/accept-operators/observe.py) sent a different random
query to each route. It found each request only in the intended container's
logs and matched the running image digest to the corresponding signed receipt.

The [local v1 signature](receipts.md) covers the deployment fields, including
the app, domain and image digest. The trigger, screenshots, terminal output
and probe results are unsigned observations. Both interfaces report the same
manual trigger. A receipt alone cannot establish which interface started a job.

## Repeat the test

Use an Apple Silicon Mac with Lima, Chrome, `playwright-cli`, OpenSSL,
Python 3.11 or later, `pexpect` and `cryptography`. We used Lima 2.2.1 and
playwright-cli 0.1.26. Download and [verify the signed arm64 Bookworm archive](installation.md#manual-verified-install).
Set `archive` to its absolute path. Run the following from the repository root.

```sh
archive="$HOME/Downloads/kaien-0.10.0-linux-aarch64-bookworm.tar.gz"
work=$(mktemp -d /tmp/kaien-ui.XXXXXXXX)
cp -R scripts/accept-operators/. "$work/"
(cd "$work" && bash run.sh "$archive")
```

The [runner](../scripts/accept-operators/run.sh) creates a disposable
[Lima VM](../scripts/accept-operators/debian.yaml) with two CPUs, 3 GiB of RAM
and a 12 GiB disk. It downloads Debian packages and `nginx:alpine`, generates a
temporary admin password, forwards port 19443 on loopback and runs the
[browser and terminal interactions](../scripts/accept-operators/exercise.py).
It then checks the apps and removes the guest. Keep only the new
`$work/evidence` directory. Browser traces and temporary files are private.
Each run creates a new signing key, deployment IDs and probes. The nginx tag
can also change. Use the [offline verifier](../scripts/accept-operators/verify.py)
on the new evidence directory and use the checksum list only for the published run.

## Dashboard screens

Before confirmation, the plan showed the image, port, route and service changes.

<img src="media/0.10.0/operators/web-plan.svg" alt="Web plan for web-accept showing nginx on port 80 and no service changes">

After publication, the dashboard reported a verified receipt and linked to
deployment history.

<img src="media/0.10.0/operators/web-published.svg" alt="Web dashboard confirming web-accept is live and providing a link to the signed receipt">
