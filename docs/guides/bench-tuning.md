# Benchmark methodology and tuning

Use this guide to separate target capacity from load-generator limits and to make repeatable
comparisons. A benchmark number is useful only with its workload, duration, machine, and run-to-run
spread.

## Choose the execution model

`fixed` runs a closed loop: each worker issues its next request after the previous request completes.
When the service slows down, the offered request rate falls too. This is useful for measuring latency
at a fixed amount of in-flight work and for avoiding an uncontrolled load increase.

`adaptive` uses the open, arrival-rate executor when a target rate is configured through `max_rps`
or a load schedule. Requests are scheduled by arrival time, so a slow response does not postpone the
next intended arrival. Despite the name, automatic adaptive rate control is not implemented;
grpctestify prints a warning. `stepping` is currently a closed-loop execution mode; use a load
schedule to vary its offered rate.

Open-model latency is measured from the intended arrival slot. This corrects coordinated omission: a
slow response does not hide the time during which the generator would otherwise have sent more
requests. Closed-loop latency is measured for each RPC, but its throughput naturally decreases as
response time rises. Do not compare the two modes as if they represented the same workload.

In open-model JSON and Prometheus reports, `dispatch` shows how many request tasks the generator
submitted, their rate over the full benchmark wall time, and the delay from each intended arrival to
task submission (average, p50, p95, and maximum). It measures generator dispatch, not confirmed
on-wire delivery. Under overload, compare this with the configured offered rate and completion
`summary.rps_observed`: admission backpressure retains arrivals but can delay their dispatch. That
dispatch delay remains included in request latency. Closed-loop runs omit `dispatch`.

## Separate client and target limits

Inspect `client_cost` in the JSON report or the console summary. `cores_used` estimates CPU occupied
by the generator; `host_cores` is the available CPU count. `generator_limited` becomes true at 80% of
host cores. If it is true, the measured rate is at least partly the client's ceiling, and the
target's maximum capacity is unknown. If throughput is low while client CPU use is low, investigate
the target or network.

For a useful capacity run, leave CPU headroom on both sides. Monitor the target independently (CPU,
memory, queue depth, and its own request metrics) and avoid running another heavy workload on the
benchmark host. A saturated target can make more client connections appear harmful; a saturated
client can make a fast target appear slow.

The built-in `--calibrate` mode is a local reference, not a theoretical maximum: its no-op service
runs in the same process and shares CPU with the generator. Use it to compare builds on the same host
and workload, not to subtract its result from a remote-service measurement.

## Control warm-up, duration, and noise

Choose a run window long enough to get beyond startup and short-lived bursts. Use `--warmup` to
exercise connection establishment and caches before measurement; warm-up calls still reach the
service and may mutate state, so use an isolated dataset or a read-only scenario when needed. Use
`--ramp-up` when the target should receive a gradual increase before the measured load.

Repeat the same candidate and baseline workload several times. Alternate their order where practical,
and compare the median together with the full range (or confidence intervals when available). Keep
the host, target, data, assertions, connection count, worker count, run duration, and load profile
fixed. Do not claim a small improvement when the run-to-run ranges overlap. Report request count and
the latency percentiles alongside throughput; averages alone can hide tail regressions.

Use a request-count bound for a fixed amount of work, or a duration bound for a steady-state window.
`duration_stop` controls what happens to in-flight calls at the duration deadline (`wait`, `close`,
or `ignore`). Ensure `request_timeout` is long enough for valid slow responses, but bounded so a
stuck target cannot keep the run alive indefinitely.

## Tune the generator

Start with the defaults, then change one setting at a time:

- `--connections` separates concurrent RPCs across HTTP/2 connections and reduces per-connection
  contention. On an 8-core M1 Pro against a reference tonic server with headroom, the measured
  throughput was:

  | concurrency | 1 connection | 2 | 4 | 8 | 16 |
  | --- | ---: | ---: | ---: | ---: | ---: |
  | 25 | 28,443 rps | 45,453 | 57,714 | 65,912 | — |
  | 50 | 30,758 rps | 49,757 | 63,992 | 75,673 | — |
  | 200 | 35,907 rps | 58,696 | 81,387 | 93,502 | 96,370 |

  The gain flattened past eight connections. These are measurements for that host and target, not
  universal expected rates. More connections can cost throughput when the service is already the
  bottleneck.
- `--cpus` controls Tokio worker threads. The default for `bench` is `min(host cores, 4)`. On the
  same host, 40,000 unary requests at concurrency 50 and eight connections produced similar
  throughput (~41k rps) with 2, 4, and 8 workers, while client CPU and instructions per request rose
  with worker count. Use fewer workers when `generator_limited` is true and more workers only when
  measurements show they help.
- `--concurrency` controls the number of workers, not the number of transport connections. Keep `connections <= concurrency`.
- Keep assertions representative of production tests. `--no-assert` is useful for a transport
  baseline, but it does not measure the cost or behavior of the real checks. `--sample-rate` and
  `--assert-mode` are available when a deliberately sampled validation workload is desired.

## Host-specific controls

On Linux, record CPU model, kernel, power source, and active frequency governor with each result.
Check whether the process is constrained by a container CPU quota or affinity before interpreting
`host_cores`. `taskset` can pin a run when you are comparing builds on a busy host; use the same CPU
set for every run. `perf stat` can collect cycles, instructions, context switches, and migrations
when available. Avoid changing the system governor on shared or managed machines; if you do control
a dedicated test host, keep that setting identical across the comparison.

On macOS, keep the machine on the same power source and let thermal load settle before measuring.
Record the processor model and macOS version. Activity Monitor or `powermetrics` can help identify
thermal pressure and competing CPU use; `sample` can identify where the client spends time. Avoid
comparing runs made under different thermal or power conditions. The built-in client CPU accounting
is available on macOS and should be read together with target-side measurements.

Across both systems, avoid comparing absolute throughput between different machines or operating
systems as evidence of a code change. Use paired runs on the same host; use instruction counts or
profiles to explain a change, and use throughput/latency to show its user-visible effect.

## End-to-end comparison

Create a benchmark document with a real assertion so the client consumes each response. For example:

```gctf
--- PROTO ---
proto/greeter.proto

--- ADDRESS ---
127.0.0.1:50051

--- ENDPOINT ---
helloworld.Greeter/SayHello

--- REQUEST ---
{"name":"benchmark"}

--- RESPONSE partial ---
{}

--- BENCH ---
mode: fixed
requests: 40000
concurrency: 50
connections: 8
cpus: 4
warmup: 3s
latency_percentiles: p50,p90,p95,p99
```

Run the identical scenario against each build and save machine-readable reports:

```bash
grpctestify bench greeter.gctf --log-format json --log-output baseline.json
grpctestify bench greeter.gctf --log-format json --log-output candidate.json
grpctestify bench-compare baseline.json candidate.json
```

Run each side more than once and preserve all reports. Check `generator_limited`, request count,
assertion pass rate, throughput, and tail percentiles before accepting the comparison. For a load
curve instead of one point, use `--concurrency-schedule` or a load schedule and retain the complete
report.

## Further reading

- [BENCH section reference](reference/sections/bench)
- [Benchmark data sources](bench-sources)
- [Command-line benchmark options](reference/api/command-line#bench-examples)
