# Your first private preview

[Try the browser demo](https://kaien.dev/demo) first if you want to explore the workflow without a server.

This lab uses the signed Kaien release, real Docker containers and the same API and worker checks as the agent workflow. Kaien prepares a reviewed Git revision, verifies its runtime image, API response and worker job, then requests independent approval for staging. The existing serving app stays live.

## Start with a disposable controller

Follow the [three-command HTTPS quickstart](../README.md#quick-start) on a fresh Ubuntu 24.04 or Debian 12 Linux VM. Allow at least 2 GiB RAM and 8 GiB disk for this source-build lab. The controller and builder must be able to reach GitHub and Docker Hub. Use synthetic data and a dedicated test host without production credentials. The builder executes trusted source code. Keep Docker, BuildKit, the admin API and MCP sockets off the public network.

The current preview contract builds the exact reviewed Git commit. Unlike the prebuilt nginx sample, it requires BuildKit. This lab installs the checksummed BuildKit 0.35.2 binaries into a dedicated private directory, creates a local worker and registers the `garden` source from the pinned 0.15.0 release commit. It does not configure Railpack or grant agent permissions.

Download and inspect the [setup script](../scripts/first-preview.sh) on the controller, then run it:

```sh
curl -fsSL \
  https://raw.githubusercontent.com/\
dengel-dev/kaien/main/\
scripts/first-preview.sh \
  -o first-preview.sh
```

```sh
sudo bash first-preview.sh
```

The script prints the authenticated dashboard review URL and preview ID after the three checks pass. Sign in with the operator password you created during installation. In **Previews**, inspect the reviewed commit, image, worker result and signed request. The status should be `requested`. The private response can also be inspected with `sudo kaien preview open ID`. There is no public unauthenticated preview link in this lab.

Choose **Approve** as the independent reviewer if you want to rehearse staging promotion. Approval alone does not promote the image. An authorized operator must choose **Promote** separately. This initial lab creates its first staging release; rollback requires a prior compatible release. The browser demo includes a prior release to illustrate rollback.

To practice switching traffic and restoring a previous revision, follow the
[migration and recovery exercise](migration-review.md) on a disposable controller.

## A measured first run

On Dec 22, 2026, the helper took **24.18 seconds** from launch to requested review on a fresh native Debian 12 arm64 VM (2 vCPU, 2 GiB RAM) after the verified 0.15.0 controller and Docker were installed. We used a local test certificate; VM provisioning, initial installation, DNS and public ACME were outside this timing. The API and worker used the same image, all three checks passed and the signed review was verified offline. No approval or promotion occurred. [Signed evidence and method](media/first-preview-015/checks.json) · [Actual review screen](media/first-preview-015/web.svg).

## Let your coding agent prepare the preview

If you prefer the agent to initiate the review, use `--setup-only` instead of the default run above. This sets up the same pinned fixture without preparing it. It prints the exact command and MCP arguments.

```sh
sudo bash first-preview.sh --setup-only
```

Create one scoped token for the client you actually use:

```sh
sudo kaien auth add-agent demo-agent \
  --can preview_inspect,preview_create,preview_verify,promotion_request
sudo systemctl restart kaien
```

Save the token privately and follow the [Claude Code or Codex connection setup](agent-example.md#connect-from-a-workstation). Use `demo-agent` as the token identity, and take the certificate from your disposable controller. The example uses an SSH tunnel to a loopback MCP listener. Keep it private. The [Kaien skill](agents.md#install-the-kaien-skill) is optional.

Give the client this request, including the exact reviewed SHA printed by the script:

> Call `kaien_preview_prepare` once for source `garden` and the exact `expected_commit` below. Report the checked revision, image digest, runtime match, API revision and worker result. Stop for independent review. If the result is blocked or incomplete, explain why.

```json
{
  "source": "garden",
  "expected_commit": "1aacda7b8f7c2c62a9e0121834e94a3dab850e85"
}
```

The controller accepts only the configured reviewed branch tip. A passing response has `status: requested`, three passing checks and an approval ID. The agent key cannot approve, promote or roll back. The human reviewer inspects the actual result in the authenticated dashboard. On Dec 22, 2026, [Claude Code 2.1.354](media/first-preview-015/claude.json) and [Codex CLI 0.172.0](media/first-preview-015/codex.json) each called the real MCP prepare tool once against the 0.15.0 controller, using separate scoped identities and distinct previews. Each returned the same reviewed commit and image with all three checks passing, stopped at `requested`, and issued a valid independently checked signature. The setup-only path also completed in 26.56 seconds with no preview created. Both test tokens were revoked and returned HTTP 401, and no previews remained after cleanup. The earlier [0.10.0 client evidence](agent-example.md#session-evidence) is preserved.

## Finish or troubleshoot

The fixture expires after 30 minutes unless retained by the release workflow. Discard a pending preview explicitly with `sudo kaien preview destroy ID` and confirm when prompted. Revoke the optional lab token with `sudo kaien auth revoke-agent demo-agent` and restart Kaien. Delete the disposable VM when finished.

If setup is interrupted, inspect `sudo systemctl status kaien-first-preview-buildkit.service`, `sudo journalctl -u kaien-first-preview-buildkit.service` and `sudo journalctl -u kaien.service` on the test host. The helper deliberately refuses to overwrite an existing setup or separately configured preview sources. The original controller configuration is saved as `/opt/kaien-first-preview/kaien.toml.before` (private, contains credentials). On a disposable VM, a clean rebuild is the simplest recovery. For an existing builder, follow the [manual preview guide](previews.md) instead.
