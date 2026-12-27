# Build-only host and runtime selection

## 0.18 decision

Use explicit placement for reviewed agent workloads. Keep the controller's
source builder on a dedicated local BuildKit Unix socket for now. Restrict a
separate build-only machine to producing artifacts for a reviewed runtime.
The existing [connected mode](fleet.md#customer-owned-node-connected-to-dengel)
already checks a signed producer statement and the runtime image ID. Its
protocol covers the enrolled app, with its own registry and receipt rules.
A deployment receipt alone cannot establish source provenance.

## Two-host evaluation

The disposable lab used separate Debian 12 ARM64 guests on one physical
machine. The builder had a private BuildKit socket, 2 virtual CPUs, 2 GiB
of RAM, 8 GiB of disk and no runtime agent. The second host had the same
architecture and an independent Docker daemon. Its policy excluded a build
daemon. The proof used a tiny operator-reviewed static BusyBox fixture.
The cold and warm builds produced the same image configuration digest.
The second build reused cached layers. The builder ran zero application
containers during both builds and receipt verification.

The [qualification script](../scripts/qualify-fleet-build.sh) is a lab
experiment. It has no production signing authority. It uses two disposable
identities with public keys exchanged separately before transfer. Its inputs
are fixed for the test. The archive is moved through the operator's private
transport without forwarding a Docker or BuildKit socket. No registry or
external scheduler is needed for this fixture.

1. On two disposable Linux arm64 guests, check for two CPUs, at least
   350 MiB available RAM and 500 MiB free scratch space. Use the reviewed
   BuildKit version and architecture-specific SHA-256 from
   [provider preparation](../examples/providers/prepare-linux.sh). Bind the
   dedicated instance only to the private socket named by the script.
2. In a fresh private directory on each guest, prepare an independent
   disposable Ed25519 test identity called `identity`, its public half
   `identity.pub`, and the separately verified opposite public key `peer.pub`.
   Agree on a new random 32-character lowercase hex challenge. Do not copy
   private keys or enroll the trial keys for real applications.
3. Use a static ARM64 BusyBox executable from the verified Debian
   `busybox-static` package under `context/busybox` and the exact offline
   Dockerfile in the script. Keep the builder tools under `bin/`.
   Run `KAIEN_TEST_DISPOSABLE=1 bash qualify-fleet-build.sh build CHALLENGE`.
   Inspect the platform, host fingerprints, plan, executable, archive hash
   and expected image ID. Deliver an independent approved copy of the exact
   statement as `approved` to the chosen runtime.
4. Copy only `image.tar`, `request` and `request.sig` to a new private
   directory on the runtime. Run the same command with `receive`. The
   host verifies approval, both identities, platform, archive and local
   limits before importing. It then verifies the immutable image ID and
   runs only that image with no network, a read-only filesystem, a non-root
   UID and bounded resources. Import does not authorize route changes.
5. Return `receipt` and `receipt.sig` for `verify` on the builder.
   The receipt confirms which runtime ran the selected image for the
   exact approved handoff. A damaged signature, changed bytes, wrong
   challenge and duplicate delivery all failed in the lab. An earlier
   dynamically linked fixture failed inside the scratch image. It produced
   no success receipt. Inspect an incomplete acceptance on the target
   before authorizing a fresh challenge.

For a real split build, require reviewed build and runtime identities,
derived content digests for the frozen inputs, an architecture-specific
immutable manifest, a bounded transfer and a runtime-signed receipt.
Keep the previous image and public route until readiness is independently
confirmed. On disconnect, query the exact operation on both hosts before
recovery. Never retry by changing host or tag. Keep builder cache, signing
identity and build credentials separate from controller state, application
secrets, agent tokens and runtime storage. A builder outage must leave
serving containers untouched.

This experiment measured one platform and a small offline artifact. It
provides no throughput or cost comparison for moving customer builds.
Before exposing a production remote builder, repeat with representative
repositories and measure end-to-end cold and warm build times, transfer
bytes and runtime resource use. A persistent local cache works today.
A fleet scheduler has no demonstrated benefit in this experiment.
