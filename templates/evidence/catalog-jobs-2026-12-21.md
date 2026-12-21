# Additional bounded agent job qualification

Date: 2026-12-21 (UTC)

Environment: disposable OVH Debian 12 x86_64 Docker host.
Controller source tree: `4eadc68fad616d4f1a8d5af8181ed53b2543eb30`
(the landed 0.16 follow-up candidate 95dd3947). Native Linux binary
SHA-256: `57c918a1efc0443fe980b928c2f1d21385ceba43e82a6993677c020eb64ed2fe`.
Job source tree: `582da6e1484e2b3fa4ff9b076100eaa22b46bb4c`.
Transferred job fixture archive SHA-256:
`577478fa16e59c5cf5ece15d6e3751573c9d3886e253c8086f9656a4c1de37eb`.

Built each reviewed non-root image from its pinned upstream base and
published it into an isolated temporary local registry. Initial execution
caught unreadable copied source files when the build context was prepared
with a restrictive umask. The Dockerfiles now assign ownership to the
non-root runtime user; rebuilt images executed successfully.

| Job | Actual temporary registry manifest digest | Expected output |
| --- | --- | --- |
| Artifact check | `sha256:8e7314a6aa51ad5b40624fac17856f9a3275404fb5c65541373bd6634f52e3a6` | SHA-256 of abc matches |
| Run digest | `sha256:0bb9283f01fe7a837c259a2faa4ec31b33c816eee322a0c59f38f16334e42d29` | 1 failed, 1 pending, 1 succeeded, 3 total |
| Plan audit | `sha256:0fe601f44dc90382d6a90831dbea190eb440055ed303e934923e7aa5af65fe9e` | publish denied |

The reviewed, pinned manifests were validated, planned, explicitly
confirmed and run through Kaien. Each exited successfully with the exact
expected JSON output. Persisted job specs matched the reviewed limits,
network none, no secrets and no volumes. Container cleanup was verified
after completion. The Run digest schedule was additionally exercised at
the supported minimum interval of 60 seconds, returned the same expected
output, and was paused. No HTTP application or job container remained.

Reproduce with `scripts/accept-catalog-jobs.py` on a disposable Linux host,
passing the candidate binary and its SHA-256 and the three individually
built and locally available registry image digests. The acceptance script
SHA-256 was
`1d052be6c9d2f9221b6bfa0b4bb17c2032a3cc8a842094ef7dc21e436fb5939f`.

The temporary registry digests are qualification evidence. Operators
build and publish their own reviewed example images.

OVH confirmed the single-use VM was absent at 23:19:27 UTC.
