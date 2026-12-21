# Node.js, Python and Go source application qualification

Date: 2026-12-21 (UTC)

Environment: disposable OVH Debian 12 x86_64 Docker host.
Controller source tree: `4eadc68fad616d4f1a8d5af8181ed53b2543eb30`
(the landed 0.16 follow-up candidate 95dd3947). Native Linux binary
SHA-256: `57c918a1efc0443fe980b928c2f1d21385ceba43e82a6993677c020eb64ed2fe`.
Source example fixture tree:
`f28aa2f4a86bc64dfce71f79a0dac3fa08100003`.

Ran `python3 scripts/accept-templates.py /absolute/path/to/kaien --hello-apps`
with the qualified Railpack and dedicated BuildKit worker. The acceptance
runner SHA-256 was
`18314bb1716dddd5dd664a80d6168e7ddd27c5aa9cb14a21300c0c291a046c58`.

| Application | Actual runtime | Builder | Runtime image ID |
| --- | --- | --- | --- |
| Hello Node.js | 22.24.0 | Railpack | `sha256:10fe06c5228d33e7a9aaaa62c4e5ec85a5c72b53a15686818a858c939795f400` |
| Hello Python | 3.12.16 | Railpack | `sha256:8542bb03b5d644a9ee238338a5b185a2166619e27c268113bb1a35fb3dd156f8` |
| Hello Go | 1.26.12 | Dockerfile | `sha256:c5771a35cd79bd36d52c8a9a3102dc056ae507509da15228254b3d8e85d5ca37` |

All three reviewed source deployments reported Healthy, served their exact
response markers over HTTPS, and had verified signed receipts matching
the running image identities. Node.js and Python reported the pinned
interpreter version from the actual containers; Go reported its compiled
runtime version over the application endpoint.

Each app was stopped, its container removed and its registration deleted.
The route then returned the Linux proxy's defined no-route status (502).
The initial test incorrectly expected 404 and the Go catalog initially
listed the recipe version as the language version; the corrected run
passed all checks.

Source deployments build local images; these observed image IDs do not
claim a reproducible registry digest across separate builds.

OVH confirmed the single-use VM was absent at 23:19:27 UTC.
