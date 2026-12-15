# Diagnosing missed TLS requests

Use the diagnostic client on a separate dedicated machine with the
[private fixture](../dedicated/README.md). Run every controller arm with
the same binary, client limits, certificates and body checks. Record the
Go version, binary hashes and controller order.

From this directory, build into an empty output directory on the
operator machine. Go 1.27.0 was used for local validation.

```sh
go test -race -count=1 diagnostic.go diagnostic_test.go
go vet diagnostic.go diagnostic_test.go
export CGO_ENABLED=0 GOOS=linux GOARCH=amd64
out=$(mktemp -d)
go build -trimpath -o "$out/probe" diagnostic.go
go build -trimpath -ldflags '-X main.mode=burst' -o "$out/burst" diagnostic.go
go build -trimpath -ldflags '-X main.pacer=spin' -o "$out/spin" diagnostic.go
shasum -a 256 "$out"/{probe,burst,spin}
```

Install the desired executable as probe/probe on the generator with the
same restricted SSH command. Use the private test IP as the only CLI
argument. Each input line after the ready handshake specifies a rate
and duration in seconds. A single JSON object follows each completed
window. The burst client requires three exact 1 KiB reference bodies
named body, body-2 and body-3. Use it solely for the rolling-traffic
experiment alongside separate release identity checks.

## Interpretation

The ordinary pacer sleeps to the next due time. The spin control waits
actively and consumes extra client CPU. Keep its results separate and
retain all misses in both arms. Both use twelve Go execution slots, 128
workers, a 128-entry buffered channel, at most 128 HTTP connections,
private-CA TLS 1.3, HTTP/1.1 and the original response checks. Select a
fresh client process when changing binaries. Reuse the client between
windows in a series. Top-level latency is measured from the scheduled
start through completion of a valid response. The original qualification
rule applies to each window, including misses in its denominator.

The diagnostics object adds exact integer-microsecond histograms (n,
p50, p95, p99, max). Empty histograms contain only n. Percentiles use
nearest ranks. Durations above 4095 microseconds retain their exact
values. Do not sum percentiles from different distributions.

| Field | Observation |
| --- | --- |
| wake_us | Time from each intended start to the enqueue attempt, including missed starts and catch-up attempts. |
| sleep_wake_us | Same interval only for starts that called sleep. |
| miss_wake_us | Lateness only at full-channel misses. |
| miss_inflight | Number of workers handling requests just after a miss, measured in workers. |
| queue_us | Enqueue attempt to worker start, for every admitted slot. |
| request_us | Worker start through response check, for valid requests. |
| ttfb_us | Worker start to first response byte, sampled on the first and then every 251st admitted request, retaining valid replies only. |
| wire_us | First successful write hook to first response byte when both trace callbacks were observed in order. Includes server, network and client processing. |

A miss occurs when the channel cannot accept another scheduled slot.
misses_late_1ms counts miss observations at least 1 ms late.
misses_queue_span counts those delayed by at least 128 scheduled
intervals. misses_all_busy counts observations with all 128 workers busy.
The counters can overlap. The active-worker reading is an instantaneous
sample and can change between the failed send and observation. The
counters alone cannot assign causal responsibility to the server.

Check that attempted + missed equals scheduled, and that valid +
transport_errors + invalid_responses equals attempted. Transport errors
come from HTTP operations returning an error. Invalid responses include
body read failures, bad status, wrong protocol and content mismatch.
peak_inflight is the largest observed busy worker count.

network contains changes in Linux /proc/net/dev byte, packet and drop
counters, summed over all non-loopback client interfaces. Unavailable
counters, counter resets and changed interface sets yield null. Other
traffic or a logical interface layered on a physical interface may
inflate totals. Cross-check private NIC counters on the server before
drawing bandwidth conclusions. The top-level client_cores reports client CPU seconds divided by
elapsed seconds. These measurements include
the cost of instrumentation. Compare like-for-like diagnostic runs.

## Optional pool experiment

Do this as a separate matched pair with and without the prime command,
holding the controller, request rate and load client constant. Build
with the same Go version for both. The script verifies the ordinary
probe's source hash and inserts the additional stdin command into a
temporary copy. The original source and its build remain unchanged.

```sh
go test -race -count=1 diagnostic.go primed.go diagnostic_test.go primed_test.go
out=$(mktemp -d)
bash build-primed.sh "$out/primed-probe"
```

Install that binary at the usual restricted probe path. Start a new
process for each arm. Keep the 4,000/s warmup, ten 48,000/s confirmation
windows and five-minute window. For the primed arm only, send the line
`prime` after the warmup and before the first confirmation. Read and
archive its JSON response separately. Record the full cost including
the warmup, barrier and all failures. The command can run once per
process. Do not retry until it passes or fold it into a measured window.

Each job waits at the HTTP GotConn hook after obtaining a TLS connection.
The barrier releases after all 128 jobs obtain connections or report
failure. The ordinary client timeout applies. Each job requires a
successful HTTP/1.1 response with the entire expected body. The primed
flag requires 128 distinct live connections at the barrier, 128 validated
replies, no repeat assignments and all 128 sockets still open at the
post-check. Fresh and reused count distinct connections classified
by the first GotConn for each job. Retries count additional GotConn
events. The held and open_after counts reflect local socket observations.

The following window reports diagnostics.primed_reused, the number of
those same open sockets on which the client wrote additional data and
received at least 1 KiB of encrypted traffic. This is a socket reuse
indicator. Only the normal HTTP and body checks count valid requests.
Every window reports diagnostics.fresh_dials, the successful TCP dials
during that window, including any subsequently failed TLS setup.
Fresh dials and prior socket reuse need not sum to 128. Compare release
timing, errors, unsent slots and client CPU with the same instrumented
client in both arms. Connection reuse cannot by itself prove why a slot
was missed.
