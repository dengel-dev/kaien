# Fixed-rate TLS probe with worker-owned connections

This is a separate load generator for the 1 KiB HTTP/1.1 fixture. Keep
the original client as a control. Report results by client and controller.
A passing trial here does not supersede missed slots in another trial.

## Build and run

From scripts/benchmarks/real with Go 1.27.0, use an empty output directory.

```sh
go vet paced.go paced_test.go
go test -race -count=1 paced.go paced_test.go
out=$(mktemp -d)
CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -trimpath -o "$out/paced-probe" paced.go
shasum -a 256 paced.go "$out/paced-probe"
```

For a local accounting smoke test only, run the following command.
The generated requests and the TLS fixture compete for the same host.
The smoke checks the counts against a second counter at the server.
It cannot qualify a controller.

```sh
KAIEN_LOCAL_PACER_SMOKE=1 go test -count=1 -v -run TestLocalPacing paced.go paced_test.go
```

For dedicated measurements follow [pressure.md](pressure.md). Install the
binary in place of probe/probe on the separate private generator. Keep
the same restricted command, pinned fixture CA and 1024-byte body.
The client accepts only the private IPv4 address argument on port 443,
with an optional second argument 18443 for fixture tests including loopback.
It validates app.test with TLS 1.3, prints ready and accepts two integers
(rate and seconds) per line. Each line yields one JSON result. Use one
process per trial. After the ordinary 4000/s warmup for six seconds run
ten 48000/s windows of six seconds each and one of 300 seconds. Preserve
all outputs including warmup and failures. Do not send a prime command.

## What changes

- The generator uses the same GOMAXPROCS of 12. Two producer goroutines
  lock to separate OS threads and spin on the monotonic clock. Even and
  odd slots use one shared base time and the same absolute rate. Neither
  waits for completions. A late slot never shifts later deadlines. This
  spends CPU on the generator. Locking a thread does not reserve a core
  or prevent OS or runtime preemption.
- A shared FIFO holds up to 128 waiting requests. A full queue counts as
  a miss. Additionally, a slot at least 128 request intervals late at
  enqueue or dispatch counts as a miss, even if capacity remains. At
  48000/s that cutoff is 2666666 ns. This bounds catch-up after a stall.
- Each of 128 consumers keeps one TLS connection across windows. Ordinary
  scheduled requests include all handshakes and validate each body.
  There are no extra priming requests. Each socket carries at most one
  in-flight request. Failures are recorded and retire the socket. Only a
  future slot can dial a replacement. There are no retries or redirects.
- Latency includes the original scheduling delay, queueing, connection
  establishment if needed, response and byte check. Each valid reply
  contributes once. Per-worker fixed bins cover 0 through 20000 us and
  sparse bins retain higher values at the same precision. Percentiles use
  nearest rank with no interpolation. Client CPU covers both producers
  and all consumers from the common start through the final drain.

## Accounting

The ordinary fields and qualification rule are unchanged. Each window
requires at least 99.9% valid responses with p95 at most 20000 us.
Never pool windows or subtract startup misses. The additional paced
object reports the body SHA-256, configuration and observed counters.

- attempted + missed = scheduled
- valid + invalid_responses + transport_errors = attempted
- queue_misses + late_misses = missed
- errors = scheduled - valid

Dials count new connection attempts. Connections used count workers
starting at least one request, including failed attempts. Connections open
is the local count held across the window boundary and cannot establish
that the peer is still listening. Max wake measures producer lateness.
Max dispatch and late_1ms refer to attempts starting at the worker,
including queueing. The latter counts delays of at least one millisecond.
These counters distinguish generator timing from response failures.
They do not assign causality for a slow response or overloaded queue.

## NMA-3144 timing experiment

The timed build separates late producer offers from expired work at
dispatch. It also sums wait from due time to accepted dispatch and time
spent between dispatch and the end of each attempted exchange. The latter
includes client scheduling, networking, TLS, the upstream and validation.
It is not a measurement of server service time. These per-worker counters
are merged after draining. Slot deadlines, queue size, worker count and
qualification rules are unchanged. Timings can influence the run, so
keep two uninstrumented controls.

Replay the December four-platform evidence with
`python3 -B missed_starts.py /path/to/kaien-four/results`. Older output
does not identify the stage of a late miss unless the maximum producer
delay rules out enqueue expiry. Unknown counts are null.

On an approved isolated pair prepared per pressure.md, use the historical
NMA-3144 paced client as earlier-probe and the NMA-3148 client as
matched-probe. Build this source as timed-probe. Keep the same inline
controller and fixture for six fresh installs. Check the original hashes
against PINNED in missed_starts.py before starting. Check remaining
time, budget and the teardown watchdog before every arm.

    for arm in earlier1 matched1 timed1 timed2 matched2 earlier2; do
        bash "$REAL/run-pressure.sh" "$arm" inline </dev/null || exit 1
    done
    python3 -B "$REAL/missed_starts.py" --crossover . > crossover.json

Inspect each short and sustained window separately. Compare the two
controls in reverse order before interpreting timing instrumentation.
Compare worker occupancy, dispatch delay and exchange duration with
controller thread wait, busiest-thread time, NIC and TCP counters.
Do not discard failed windows or claim a root cause from correlation.

## Traffic during deployments

In the four-platform campaign the same binary also accepts a deployment
window written as `4000 2 PREV NEXT`. PREV and NEXT are single digits from
1 through 3 matching the actual fixture pair. Both can be equal. Use
`4000 2 3 1` for the switch from 3 to 1 and `4000 2 1 1` for revision 1
by itself. The command accepts no other rates or durations and requires
the original body file to match the revision 1 fixture exactly.

Only the specified revisions can contribute to valid replies. Every body
must match all 1024 bytes generated by the printf command in ../fixture.sh,
including the zero padding and newline. The client preserves the ordinary
response framing, status, TLS, scheduling and timeout checks. The two
revision numbers apply to that window only. A two-field command restores
single-body validation on the same connection pool.

In deployment windows `paced.revisions` maps each allowed revision string
to its valid count, including zero. The sum must equal `valid`.
`paced.revision_sha256` maps the same keys to the lowercase SHA-256 digests
of the full expected bodies. `paced.body_sha256` always identifies the
reference file. These checks cover response content. The deployment driver
separately verifies the exact Git revision and image after each switch.

The additional worker check uses timed61, timed41 and timed62 in that
order after the six trials above. Use the same timed-probe in each.
Only the dedicated fixture sets KAIEN_PROXY_WORKERS. Replay all nine
with `python3 -B missed_starts.py --workers results`. Each arm has its
own raw rows, a client hash and the same controller hash.

## Worker headroom crossover

Use a fresh dedicated pair and an empty evidence directory. Keep the
same inline controller and timed client pinned in missed_starts.py. The
only independent variable is the worker count. Each invocation resets
the installation. Repeat in reverse order to expose ordering effects.

    for arm in timed41 timed51 timed61 timed62 timed52 timed42; do
        bash "$REAL/run-pressure.sh" "$arm" inline || exit 1
    done
    python3 -B "$REAL/missed_starts.py" --headroom . > headroom.json

Keep both trials, including unqualified windows. For each worker count
report short passes out of 20, both five-minute valid rates, missed
starts, failed attempts, p95 and p99, CPU per valid reply and working
memory. A valid replay checks the evidence structure. It does not imply
a passing performance result. Check each trial's qualified field.
