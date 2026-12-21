# Nginx template and deployment-status receiver qualification

Date: 2026-12-21 (UTC)

Environment: disposable OVH Debian 12.15 x86_64 Docker host.
Kaien development candidate: `980c694b6fc29ae1d87fffdc3024e4aaf6f4d3ee`.
Git tree: `abe0a42bd3407cc61bb4d39822adb613af0f132b`.
Linux binary SHA-256:
`21e1c2a0e7e540f4a801a01e0582ea5aa5f200d925e6534a8078a30cf30c9017`.
The development candidate still reports version 0.15.0.

Run `python3 scripts/accept-templates.py /absolute/path/to/kaien` on an isolated
Linux Docker host. Acceptance runner SHA-256:
`cf6bb58e8d2b2478795e9ac213a2dbaa7cc13b26e6a35db36db0ed1460c88041`.

- The pinned Nginx OCI image index
  `sha256:15306c4d74667b1bc983f3683fd35331b2eceb1325c860df6905b568b3a0ebbb`
  deployed through Score and served its default page over HTTPS. The controller
  reported Healthy. The running image ID matched the verified receipt:
  `sha256:1ee6c31b82039c826580f846927c8a7150b5a7f828225f033abbef92b2e9c10a`.
- A separate local Git fixture deployed from an exact commit, served the
  expected content and returned a verified signed receipt. The status receiver
  assembled the observation using actual app, deployment, receipt and signature
  checks and rejected a duplicate delivery. This initial run used synthetic
  publication input.
- Test app containers were removed after the run.

## Actual credentialless Dengel publication

The follow-up deployed the public repository
`https://git.dengel.dev/dengel/kaien.git`, published main commit
`37102032a9cd28f5c654029ab913caf93c41925d`, subdirectory
`examples/hello-node`, via Railpack on the same controller. The first
attempt exposed a contract mismatch. The publication control endpoint
supplies deployment ID, state and drained status, while the source list
supplies serving commit and receipt ID. The corrected example cross-checks
both responses before and after validating the signed receipt and runtime.

The corrected acceptance run served the expected HTTPS marker
`kaien-node-ready`. The real publication and verified receipt identified
the same serving commit and runtime image
`sha256:2484a537a60136d4a2eed111c6f2ccf2ecd2d59e01e4de1fc7b7f9d38be629eb`.
The receiver stored exactly one observation and rejected duplicate delivery.
Test application containers were removed.

The command was:
```sh
python3 scripts/accept-templates.py /absolute/path/to/kaien \
  --publication-only --publication-repository https://git.dengel.dev/dengel/kaien.git \
  --publication-subdirectory examples/hello-node --publication-port 8080 \
  --publication-marker kaien-node-ready
```

Corrected acceptance runner SHA-256:
`01b7710967dc76dd09632e79f3c5733d50d44f20c54e8e6ff96c443a391df97f`.
Corrected receiver SHA-256:
`82cdb7f296c10a54fae63c556f42382543301afabd85594355b7873d4d367ea2`.
