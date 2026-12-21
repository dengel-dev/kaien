# PostgreSQL and Valkey managed service qualification

Date: 2026-12-21 (UTC)

Environment: disposable OVH Debian 12.15 x86_64, Docker 20.10.24, API 1.41.
Kaien development tree `abe0a42bd3407cc61bb4d39822adb613af0f132b` plus the
service network attachment implementation from NMA-3322. Patched Linux binary
SHA-256:
`fd0385e64343ae4961e835f1416517cda9aac6f698700dfed9d11e88209102cf`.
The compiled containers.rs SHA-256 was
`1e62c7e79e54a6940d1c6861aacc5c4b3613e0464595f768512d8d8b4b8b253f`.
The final local regression test adds bounded mock response waits without
altering the qualified runtime implementation.

The initial managed-service acceptance provisioned both services but failed
to create the bound app. A direct Docker API 1.41 request reproduced the
rejection of multiple network endpoints at creation. Creating on the Kaien
bridge, connecting the two private networks before starting the process,
then starting succeeded. The fix uses that sequence and removes the created
container on attachment or startup failure. Local orchestrator unit tests
(37) and Clippy passed, including a request-order and cleanup regression.

Ran `scripts/test-managed-services.sh` against the patched disposable
controller with KAIEN_TEST_POSTGRES=16.16 and KAIEN_TEST_VALKEY=8.1.13.
The original suite passed after the fix:

- Both services provisioned, healthy, internal private network and no host port.
- Attached app could write and read the records using generated credentials.
  Unrelated network access and disallowed deletion/deprovision were rejected.
- Both backup restores into separate service volumes returned the original
  records via the attached app.
- Credential rotation preserved records, changed both credentials and allowed
  authenticated reads.
- All app and service containers were removed; retained test volumes were
  disposed of with the single-use VM. OVH confirmed the instance was absent
  at 22:56:51 UTC.

Actual loaded image IDs and registry digests matched the observed upstream
manifest indexes for the selected version tags.

| Service | Registry index | Runtime image ID |
| --- | --- | --- |
| PostgreSQL 16.16 Alpine | `sha256:e7642ac3e515e24afb33f63eb6a21f3326e4c0ae6110129f5ef206ee48502c93` | `sha256:f67ed0fd71923a18e1e67a6a1a3592056b3b85616fdff9c8dc17ef2ea0ebc729` |
| Valkey 8.1.13 Alpine | `sha256:bed06242130285d540e3ab29a3a4128b72a05aeef0753d89320d5c1bd9a3998f` | `sha256:9691d2ab6f4349ff47a87c83aad4037d7f5f3a4900a43c4fcd206bffe33a9825` |

The managed-service provisioner selects exact version tags. This evidence
records the actual digest at qualification time. The provisioner does not
enforce the OCI index digest on subsequent pulls. Linux amd64 qualified.
