# Agent job and queue worker qualification

Date: 2026-12-21 (UTC)

Environment: disposable OVH Debian 12.15 x86_64 Docker host.
Kaien development candidate: `980c694b6fc29ae1d87fffdc3024e4aaf6f4d3ee`.
Git tree: `abe0a42bd3407cc61bb4d39822adb613af0f132b`.
Linux binary SHA-256:
`21e1c2a0e7e540f4a801a01e0582ea5aa5f200d925e6534a8078a30cf30c9017`.

Built the LangGraph, Mastra and queue-worker examples from that exact tree on
the disposable host and assigned each a digest in an isolated local registry.
The temporary image digests observed were:

- LangGraph: `sha256:ced96b8af2b6fe181e444a510019a448ba9954f18e5e5d6c7e205aac9deddcab`.
- Mastra: `sha256:5b65b021aed3c8cda429426a7d48f6df7b43b604605f0523372851e171eeb7cd`.
- Queue worker: `sha256:8d425f4a9be62bc5b3e0813b07dab7cd64131cbe4d599e5a0737905735890f37`.

Used `scripts/accept-agent-jobs.py` with the exact native Kaien binary and
reviewed fixture image digests. Both classifier jobs returned the expected
output with network and secrets disabled, including scheduled runs. The queue
worker produced six exact results through crash, restart, replacement and
rollback, with an observed recovery of 7.02 seconds.

The same suite passed explicit confirmation, duplicate rejection, nonzero
exit, timeout, stop, controller restart, secret rotation and redaction,
volume persistence, schedule retries and worker crash limits. It verified no
HTTP apps and no owned containers remaining. The temporary registry images
were for qualification only. Users build and publish their own reviewed
example images.
