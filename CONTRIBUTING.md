# Contributing to kaien

[Dengel](https://dengel.dev/dengel/kaien) is the canonical source.
The [GitHub repository](https://github.com/dengel-dev/kaien) mirrors the
approved source and hosts releases. Use [GitHub Issues](https://github.com/dengel-dev/kaien/issues)
for public bugs and feature requests. Include the version, distribution,
CPU architecture, steps and expected and actual output. Remove secrets
and private hostnames. Follow [SECURITY.md](SECURITY.md) for vulnerabilities.

By taking part you agree to the [Code of Conduct](CODE_OF_CONDUCT.md).

New to the codebase? [docs/architecture.md](docs/architecture.md) explains how the
crates fit together and how a deploy actually proceeds — it is the fastest way in.

## Building

kaien needs a few native dependencies beyond a Rust toolchain:

```bash
# Debian/Ubuntu
sudo apt-get install pkg-config libssl-dev cmake
```

`libssl-dev` is for the proxy's TLS backend; `cmake` is for `flate2`'s zlib-ng
backend. On macOS, `brew install openssl@3 cmake` and set `OPENSSL_DIR`.

The admin UI is embedded into the binary at compile time from `ui/build`, which
is **not** checked in. Build it first or the workspace will not compile:

```bash
cd ui && npm ci && npm run build
```

A stale `ui/build` produces a binary with a stale admin interface and no
warning, so rebuild it when you change anything under `ui/src`.

## Package manager

The UI uses **npm**. Please do not commit a `pnpm-lock.yaml` or
`yarn.lock` — mixed lockfiles resolve different dependency versions and make
builds non-reproducible.

## Before opening a pull request

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

For the [upgrade contract](docs/compatibility.md), run
`bash scripts/check-readiness.sh` in a disposable checkout. Supply
`KAIEN_PREVIOUS_BIN` to exercise the previous configuration too.

CI runs all three, plus `cargo audit` and an npm audit.

## Template contributions

Follow the [template guide](docs/templates.md) and catalog schema. Run
`make check-templates` to validate the catalog and run the offline tests.
Submit candidate entries with reproducible setup and teardown instructions.
Record independent qualification evidence before marking a template verified.

## Tests

Security-relevant changes need an adversarial test — one that asserts the attack
fails, not merely that the happy path works. Tests that need a Docker daemon
should be marked `#[ignore]` and documented in the PR.

## Platform notes

The proxy (`kaien-proxy`) only compiles on Linux; on macOS a stub is used and
`cargo test` skips those modules. Anything touching `linux.rs` or `certs.rs`
must be tested on Linux.

## Licence

Contributions are accepted under AGPL-3.0, the licence in `LICENSE`.

## Security-relevant changes

Anything touching authentication, routing, TLS, the agent, or the MCP surface
needs an adversarial test — one asserting the attack *fails*, not merely that
the happy path works. `crates/kaien-api/tests/auth_middleware.rs` is the model.

Read [docs/security.md](docs/security.md) first for the threat model, so a change
does not quietly widen it.
