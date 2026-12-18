# Packaging Kaien

Build from a clean checkout of the [Dengel source](https://git.dengel.dev/dengel/kaien).
GitHub mirrors the project and hosts issues. The MCP Registry uses that mirror
for its GitHub namespace. Keep the release, manifests, executables and
example versions in sync. Use a new version for any change to a published
artifact.

## MCP adapters

The [Python](pypi/README.md) and [Node](npm/README.md) packages implement the
same stdio interface. Each connects to an existing controller through a local
SSH forward. Neither installs the controller. An agent token and the public
listener certificate stay on the workstation.

From the repository root, with Python 3.11+, uv, Node 22.9+, npm, OpenSSL and
mcp-publisher installed, build and test in temporary environments.

```sh
set -eu
tmp=$(mktemp -d)
sh packaging/build-python.sh
sh packaging/build-npm.sh
uvx twine check dist/kaien_mcp-0.10.0*
uv venv "$tmp/venv" --python 3.11
uv pip install --no-index --python "$tmp/venv/bin/python" dist/kaien_mcp-0.10.0-*.whl
npm install --prefix "$tmp/node" --ignore-scripts --no-audit --no-fund "$PWD/dist/kaien-mcp-0.10.0.tgz"
python3 -B scripts/test-quickstart.py
python3 -B packaging/test_adapters.py "$tmp/venv/bin/kaien-mcp" "$tmp/node/node_modules/.bin/kaien-mcp"
npm publish --ignore-scripts --access public --dry-run ./dist/kaien-mcp-0.10.0.tgz
mcp-publisher validate packaging/server.json
```

The test listener binds only to 127.0.0.1:17800. Stop any existing SSH
forward on that port before testing. The fixture checks the SSE handshake,
JSON-RPC messages, reconnects, certificate verification, token permissions
and rejection of a foreign endpoint. It uses no production credentials.

Release the reviewed wheel and source distribution to PyPI, then verify the
public package and its MCP ownership marker before submitting server.json.
Publish the tested npm tarball with lifecycle scripts disabled. Compare
registry digests against the files you tested. Repeat the adapter tests from
clean, version-pinned registry installs.

## Rust controller

Build the web UI first. Cargo needs each path dependency to be independently
installable from the registry. The staging script copies tracked crate sources,
pins internal dependencies, bundles compile-time assets and exposes the
controller as the package `kaien`. It leaves the development workspace intact.
Use stable Rust with workspace publishing support and a new staging directory.

```sh
set -eu
(cd ui && npm ci && npm run build)
tmp=$(mktemp -d)
python3 packaging/stage-crates.py "$tmp/src"
cd "$tmp/src"
cargo +stable package --workspace --locked
cargo +stable publish --workspace --locked --dry-run
```

Inspect the archives in target/package. Publish the verified set in dependency
order. If the registry limits new crate creation, wait for the stated reset
time and resume with the remaining packages. Never reuse a released version
with different contents. Verify the controller on Linux with
`cargo install --locked --version 0.10.0 kaien` and `kaien --version`.
The Cargo install provides the executable only. The signed Linux release
installer also sets up Docker and the system service.
