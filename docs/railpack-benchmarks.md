# Which part of deployment can Kaien improve?

13 December 2026. Local Linux ARM64 fixtures, Kaien 0.7.6-rc.1 from
916545e20aa6844b4e267fbaf8afde8140e4b25e. The release executable's
SHA-256 was 1088b7039979db3e9dd6ad79c14270e502eafab0ac822b4dcabc6cac97450cb7.
The host also ran other applications. Treat these numbers as exploratory.

[Railway uses Railpack](https://docs.railway.com/builds/railpack) and
[documents variable cache availability](https://docs.railway.com/builds/build-configuration).
Its [health check](https://docs.railway.com/deployments/healthchecks)
can gate activation. Monitoring that endpoint ends at activation.
[Railway rollback](https://docs.railway.com/deployments/deployment-actions)
can restore a successful image and variables. No hosted Railway environment
or other vendor account was used here.

## Should Kaien share the mount cache across edits?

Keep the current policy. Railpack's [cache-key option](https://railpack.com/platforms/buildkit-frontend)
names cache mounts. A different prefix still permits ordinary layer reuse.
The original 42-build pilot reused layers across both configurations, so
we excluded it from the comparison. The next 42 builds used different
package file bytes with equivalent contents to prevent that shortcut.
Both arms used the same plan hashes. The stable prefix won 10 of 20 pairs.

| Node change | Per-tree prefix, seconds | Stable app prefix, seconds | Stable wins | Paired median difference |
|---|---:|---:|---:|---:|
| Code only | 3.854 (2.800-4.706) | 4.182 (2.573-4.868) | 4/10 | +0.070 s |
| Dependency and package version | 5.077 (4.685-5.995) | 5.030 (3.962-7.841) | 6/10 | -0.144 s |

Values are median (min-max) through a verified response. Differences are
computed within pairs before taking the median. Two unpaired seed builds
are excluded. Railpack prepare took about 30 ms at the median. Build and
Docker archive export took 2.73-3.82 seconds at the median across groups.
This small npm fixture tests the cache policy in isolation. It cannot
predict gains for a large dependency tree or other languages.

[Reproduction and methodology](../scripts/benchmarks/matched/README.md)
and [raw samples](../scripts/benchmarks/matched/samples/) are available.


## How fast can a reviewed release go live in private staging?

The Kaien binary built the [example API and worker](../examples/preview/)
from local Git. Removing its Dockerfile forced automatic Railpack selection.
The initial Python stage took 62.963 seconds, after the unrelated Node
tests had warmed the builder. Each of the next ten commits produced its
own image. The changes were comment edits to app.py. The experiment used
one controller with trusted inputs and no production traffic.

| Elapsed seconds for ten changes | Median | Min | Max |
|---|---:|---:|---:|
| Stage and verify route, revision, runtime and job | 8.241 | 6.705 | 9.077 |
| Request and scripted review including denial checks | 0.150 | 0.070 | 0.359 |
| Promote approved image, check signed reply, replay and read live version | 0.240 | 0.140 | 0.479 |
| Restore baseline, check signature, image and live version | 0.360 | 0.147 | 0.715 |

All ten promotions used the image checked in preview. Every rollback
restored the baseline image. In one additional fault injection the worker
passed before promotion and failed after the switch. From the promotion
request through automatic recovery, inspection of the recovery events
and a fresh live read took 1.234 seconds. The fixture found no remaining
containers after teardown.

This is a private routing switch between already running revisions. The
times exclude human review, production routing, external registries and
stateful recovery. Never use them as a comparison to a fresh deployment.
The distinction worth testing with users is the proof an agent can present
for an exact image and functioning job before and after the switch.
