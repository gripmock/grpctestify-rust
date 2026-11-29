# Command Line Interface

Reference for the Rust CLI.

## Synopsis

```bash
grpctestify [OPTIONS] [PATH]... [COMMAND]
```

## Quick workflow

- If no subcommand is provided, `grpctestify` runs tests using the provided paths
- `run` is available explicitly, but optional for normal usage
- Global flags include verbosity, optimization, shell completion, and version (`-v`, `-O`, `--completion`, `-V`)
- Typical flow: `check` -> `run` -> report flags in CI

## Precedence quick map

- `run` mode runtime keys: `section attributes > OPTIONS > CLI runtime baseline/defaults`
- `bench` mode profile keys: `CLI bench flags > BENCH section > bench defaults`
- Address/TLS/compression also involve env fallbacks; see [OPTIONS](../sections/options) and [BENCH](../sections/bench).

## Naming migration note

- Runtime option/attribute canonical naming is snake_case (`retry_delay`, `no_retry`, `#[retry_delay]`, `#[no_retry]`).

## Commands

- `run [TEST_PATHS]...` - run tests (default command)
- `replay <BUNDLE>` - validate and replay a captured failure bundle
  (`--allow-version-drift` overrides a recorded/current version mismatch)
- `bench [TEST_PATHS]...` - run load benchmark mode for `.gctf` scenarios
- `bench-compare <BASELINE> <CURRENT>` - compare two bench JSON reports and gate on regressions
- `bench-aggregate <FILES...>` - fold many bench reports into one matrix document (`json` or `csv`)
- `check <FILES...>` - validate `.gctf` syntax and semantic rules
- `fmt <FILES...>` - format `.gctf` files
- `inspect <FILE>` - inspect parsed file structure (`text` or `json`)
- `explain <FILE>` - show execution explanation (`text` or `json`); multi-document chains also get a Mermaid sequence diagram
- `graph [PATHS...]` - visualize directory-fixture topology (`_setup`/tests/`_teardown`) as a text tree or Mermaid flowchart
- `list [PATH]` - list discovered tests for tooling and IDE integration
- `reflect [SYMBOL]` - list reflected services and methods from a target server
- `grpcurl <FILE>` - generate a `grpcurl` invocation from an existing `.gctf` file
- `call [FILE]` - call a gRPC method or HTTP endpoint without assertions (or inline: `call -e <pkg.Service/Method> -d '<json>'`,
  no file needed)
- `health <ADDRESS>` - check gRPC service health
- `lsp` - start language server protocol mode
- `index <PATH...>` - build/rebuild data source indexes (`--force` rebuilds; `--stats` shows index statistics)
- `query [PATH...]` - query data sources with `-q, --query`, or use `-s, --shell` for interactive
  mode; supports `-f, --format` (`json`, `csv`, `table`, `line`, `tsv`; default `table`),
  `-n, --limit`, `-o, --offset`, `-c, --columns`, `--order-by`, `--output`, and `--no-header`
- `gen grpcurl [--execute] <grpcurl-args>` - generate a `.gctf` file from a grpcurl invocation
- `docs [PATH]...` - generate Markdown API docs from `.gctf` test files
  (`-o, --output <DIR>`; default `docs/api`, `--coverage <PATH>` to embed coverage from a prior
  JSON report)
- `plugins <COMMAND>` - install, list, search, inspect, remove, update, or upgrade `.rhai` plugins
- `mcp` - run the local MCP server over stdio, scoped to the process current directory with
  loopback-only network access; see [MCP setup and tools](../../features/mcp)
- `play` - launch the web UI playground (proto reflection, saved requests, history, environments)
- `scaffold --endpoint <SERVICE/METHOD>` - generate a runnable `.gctf` test from a proto file, descriptor, or server reflection

## Global options

- `-v, --verbose` - verbose output
- `-O, --optimize <LEVEL>` - optimizer level: `0` (none), `layout`, `1` (safe), `2` (advisory), or `3` (aggressive)
- `-V, --version` - print the version
- `NO_COLOR` env var - disable colorized output (no dedicated CLI flag)
- `--completion <SHELL_TYPE>` - install shell completion (`bash`, `zsh`, `fish`, `elvish`, `powershell`)

## Environment variables

These process environment variables provide defaults or configure related
features. A file's explicit settings or the command-line options described
above may take precedence.

| Variable | Effect | Details |
| --- | --- | --- |
| `GRPCTESTIFY_ADDRESS` | Fallback target when a test omits `ADDRESS`; also used by `reflect`, `call`, and `bench` | [ADDRESS](../sections/address) |
| `GRPCTESTIFY_COMPRESSION` | Default gRPC compression (`gzip`; otherwise none) | [OPTIONS](../sections/options) |
| `GRPCTESTIFY_TLS_CA_FILE`, `GRPCTESTIFY_TLS_CERT_FILE`, `GRPCTESTIFY_TLS_KEY_FILE`, `GRPCTESTIFY_TLS_SERVER_NAME` | TLS defaults for tests without corresponding `TLS` fields | [TLS and mTLS](../../features/tls) |
| `TOKIO_WORKER_THREADS` | Also honored for benchmark worker threads when `--cpus` is not set | [BENCH](../sections/bench) |
| `GRPCTESTIFY_PLAY_TOKEN` | Set a persistent token when exposing Play on a non-loopback host | [Play](../../playground) |
| `GRPCTESTIFY_TRUST_PLUGINS`, `GRPCTESTIFY_NO_PLUGINS` | Control approval or refusal for script-plugin execution | [Plugin trust](../../plugins/custom-scripts#trusting-a-script) |
| `GRPCTESTIFY_HOME` | Select the user state directory used for plugin catalogue data | [Plugin installation](../../plugins/installing) |
| `GRPCTESTIFY_DIMENSION_MEMORY_BUDGET` | Set the memory budget for benchmark dimension data | [Benchmark data sources](../../bench-sources#memory-budget) |

Play project environment files are separate from process variables; see the
[Play guide](../../playground). `NO_COLOR` is listed with the global options
above.

## Run options

- `--protocol <PROTOCOL>` - wire protocol (`grpc`, `grpc-web`, `connectrpc`; default `grpc`)
- `--exclude <PATTERN>` - exclude files/directories by glob (repeatable)
- `--tags <TAGS>` - include only tests containing all provided tags (from `META.tags`)
- `--skip-tags <TAGS>` - exclude tests containing any provided tags (from `META.tags`)
- `-p, --parallel <N|auto>` - parallel workers (`auto` by default)
- `-d, --dry-run` - print execution plan without running requests
- `-s, --sort <TYPE>` - sort discovered test files (default `path`)
- `--log-format <FORMAT>` - file report format (`json`, `junit`, `allure`, `yaml`, `html`); for
  Allure 3 generation, see [Report formats](report-formats.md#allure)
- `--log-output <OUTPUT_FILE>` - output path for file report
- `--stream` - emit streaming JSON events for integration
- `-t, --timeout <SECONDS>` - per-test timeout (default `30`)
- `-r, --retry <COUNT>` - retry count for failed network calls (default `0`)
- `--retry-delay <SECONDS>` - initial retry delay (default `1`)
- `--no-retry` - disable retry mechanisms completely
- `--progress <MODE>` - progress style (`auto`, `dots`, `verbose`, `none`; default `auto`)
- `--data <PATH>` - use a CSV, TSV, or NDJSON data source to expand each test file into cases
- `--data-format <FORMAT>` - override the data format (`csv`, `tsv`, `ndjson`; otherwise inferred from the extension)
- `--only-changed` - run files whose contents differ from `--since`
- `--since <REF>` - Git ref for `--only-changed` (default `HEAD`)
- `--no-assert` - skip assertion evaluation and print raw responses
- `--mutation` - run assertion mutation analysis after a passing baseline; see [Mutation testing](../../features/mutation-testing)
- `--coverage` - generate API coverage report
- `--coverage-format <text|json|html>` - coverage output format
- `-w, --write` - write actual server responses back to test files (snapshot mode)
- `--env-file <PATH>` - public HTTP Client environment JSON file
- `--private-env-file <PATH>` - private HTTP Client environment JSON file
- `--env <NAME>` - select an HTTP Client environment
- `--variable <NAME=VALUE>` - set a public HTTP Client variable (repeatable)
- `-P <NAME=VALUE>` - set a private HTTP Client variable (repeatable)
- `--capture-exchange` - capture request/response exchanges even when the reporter does not need them
- `--failure-bundle-dir <DIR>` - write a replay bundle for each failed test
- `--failure-bundle-redact <JSON_POINTER>` - redact an additional scenario, fixture, or data-row field (repeatable)

`--log-format` accepts `json`, `junit`, `allure`, `yaml`, or `html`; it may be
comma-separated to produce several formats. If `--log-output` is omitted, the
run continues and report generation is skipped with a warning. One format uses
the exact output path (a directory for Allure); multiple formats use a
directory that receives one file per format.

## Subcommand options

- `fmt`: `-w, --write` rewrites files in place (without `-w`, checks formatting)
- `check`: `--format <text|json>`, `--bench` to validate `BENCH` configuration
- `inspect`: `--format <text|json>`
- `explain`: `--format <text|json>`, `--against <REPORT_JSON>` (post-hoc: correlate against a prior
  `run --log-format json` report — shows actual per-assertion pass/fail + timing instead of just the static plan)
- `graph`: `--format <text|mermaid>`
- `list`: `--format <text|json>`, `--with-range`
- `reflect`: `--protocol`, `--address <ADDR>`, `--plaintext`, `--insecure`, `--format <text|json>`,
  `--list-methods`, `--filter <SUBSTRING>`, `--describe <SERVICE/METHOD>`,
  `--tls-ca <FILE>`, `--tls-cert <FILE>`, `--tls-key <FILE>`
- `lsp`: `--stdio`
- `call [FILE]`: `-e <SERVICE/METHOD>` + `-d <BODY>` (inline call without a file), `--address`,
  `--protocol`, repeatable `-H, --header`, `-i, --include`, `-v, --verbose`, `--vv`, `-o, --output`,
  `-D, --dump-header`, `-s, --silent`, `-S, --show-error`, `-f, --fail`, `-L, --location`,
  `--connect-timeout` (default `30` seconds), and `--max-time` (default `60` seconds), plus `--insecure`, `--plaintext`,
  `--tls-ca <FILE>`, `--tls-cert <FILE>`, `--tls-key <FILE>` (TLS flags override the file's TLS section, and
  are the sole TLS source in inline `-e` mode), `--bench`, `--concurrency <N>`, `--requests <N>`,
  `--duration <DURATION>`
- `health <ADDRESS>`: `--protocol`, repeatable `--service <NAME>`, `--format <text|json>` (default
  `text`), `--tls`, `--insecure`, `--timeout <SECONDS>` (default `10`), `--watch`, `--interval`
  (default `1` second), and `--watch-timeout` (default `60` seconds)
- `replay`: `--allow-version-drift` to allow replaying a bundle produced by another grpctestify version
- `scaffold`: required `--endpoint <SERVICE/METHOD>`, `--proto <FILE_OR_DIR>`, `--descriptor <FILE>`, `--reflect`,
  `--address <ADDR>`, `-o, --output <FILE>` (stdout if omitted), `--force`, `--protocol`, `--tls`, `--insecure`, `--plaintext`
- `bench` (selected):
  - mode/profile: `--mode <fixed|stepping|adaptive>`, `--profile <functional|load|stress|spike|soak>`
  - stop conditions: `-n, --requests`, `-d, --duration`, `--max-duration`
  - load profile: `--max-rps`, `--load-schedule`, `--load-start`, `--load-step`, `--load-end`, `--load-step-duration`, `--load-max-duration`
  - concurrency sweep (second axis): `--concurrency-schedule <const|step|line>`, `--concurrency-start`,
    `--concurrency-end`, `--concurrency-step`, `--concurrency-step-duration`
  - methodology: `--warmup`, `--ramp-up`, `--duration-stop`, `--skip-first`, `--count-errors-in-latency`, `--latency-percentiles`
  - runtime/transport: `--protocol`, `--address`, `-c, --concurrency`, `--connections`,
    `--connect-timeout`, `--request-timeout`, `--keepalive`, `--cpus` (defaults to min(cores, 4);
    also honors `TOKIO_WORKER_THREADS`)
  - validation/progress: `--assert-mode`, `--no-assert`, `--sample-rate`, `--progress-interval`
  - profiles: `--profile <name>`, `--list-profiles`, `--profile-file <path>` (see [BENCH § Profiles](../sections/bench#profiles))
  - metadata/output: `--name`, `--log-format`
    (`console`/`json`/`csv`/`ndjson`/`prometheus`/`detail-json`), `--output`, `--collect-details`
    (per-request details in the report for any format)
    `--allure-output-dir <dir>` (emits the shared `allure-results` contract — one result per benchmarked
    endpoint — plus a raw `benchmark-report.json`)

## Bench examples

```bash
# Constant profile for 60 seconds
grpctestify bench tests/ --duration 60s --concurrency 16 --max-rps 200

# Step profile (ghz-style)
grpctestify bench tests/ \
  --duration 40s \
  --load-schedule step \
  --load-start 50 \
  --load-step 10 \
  --load-end 150 \
  --load-step-duration 5s

# Use BENCH section defaults, override progress heartbeat
grpctestify bench tests/ --progress-interval 2s

# Concurrency sweep: every level measured in full, all of them in one report
grpctestify bench tests/ \
  --requests 100000 \
  --concurrency-schedule step \
  --concurrency-start 1 \
  --concurrency-end 64 \
  --concurrency-step 16 \
  --log-format json --log-output sweep.json

# Fold several runs into one matrix a chart step can read directly
grpctestify bench-aggregate results/*.json --format csv -o matrix.csv
```

`bench-aggregate` takes any number of reports. A report produced by a sweep contributes one row per
concurrency level; an ordinary report contributes one row. CSV emits one column per percentile seen
across the inputs, so tail percentiles are not flattened away.

`reflect --plaintext` expects `http://...` or `host:port` addresses. It is rejected for explicit
`https://...` addresses. `reflect --insecure` forces skip-verify even for an explicit `https://` address
(a bare `host:port` already skips verification by default).

`health`/`scaffold --tls` requests a verified TLS connection — without it, `health` and `scaffold --reflect`
connect in plaintext by default (TLS-with-skip-verify only via `--insecure`).

## Explain and graph examples

`explain` on a multi-document chain leads with a `FLOW` summary (step, endpoint, expectation kind) plus
a fenced Mermaid sequence diagram — paste either straight into a markdown file and GitHub/VitePress render
it natively:

```bash
grpctestify explain tests/chain.gctf
```

```mermaid
sequenceDiagram
    participant Client
    participant Server
    Client->>Server: 1. grpc.health.v1.Health/Check
    Server-->>Client: response
    Client->>Server: 2. grpc.health.v1.Health/Watch
    Server--xClient: error
```

`graph` visualizes directory-fixture topology (`_setup` → sibling tests → `_teardown`,
in either file family) across a whole directory:

```bash
grpctestify graph tests/ --format mermaid
```

```mermaid
flowchart TD
  subgraph s0["tests/"]
    n0["chain.gctf (Check → Watch)"]
  end
```

## Health

```bash
# Check overall server health
grpctestify health localhost:50051

# Check specific service
grpctestify health localhost:50051 --service my.Service

# JSON output
grpctestify health localhost:50051 --format json

# Skip TLS verification
grpctestify health localhost:50051 --insecure

# Verified TLS connection
grpctestify health localhost:50051 --tls
```

## Call

```bash
# One call from a file
grpctestify call test.gctf

# One call without a file
grpctestify call -e pkg.Service/Method -d '{"id":1}' --address localhost:4770

# Run a test file as benchmark
grpctestify call test.gctf --bench --concurrency 10 --requests 1000

# Skip TLS verification
grpctestify call test.gctf --insecure
```

`--address` overrides the file's `ADDRESS` section and `$GRPCTESTIFY_ADDRESS`; `bench` takes the same
flag.

## Reflect

`reflect`'s positional argument is a service symbol or `service/method` symbol — not a `.gctf` file, and
not the address. Pass the server address via `--address` (or `$GRPCTESTIFY_ADDRESS`).

```bash
# List all methods with signatures
grpctestify reflect --address localhost:50051 --list-methods

# Describe a specific method
grpctestify reflect --address localhost:50051 --describe my.Service/Method

# JSON output
grpctestify reflect --address localhost:50051 --format json

# TLS client certificate
grpctestify reflect --address localhost:50051 --tls-cert client.pem --tls-key client.key
```

## List

List discovered `.gctf` test files. Intended for tooling and IDE integration;
the default output is JSON.

```bash
grpctestify list [PATH] [--format <text|json>] [--with-range]
```

Flags:

- `PATH` - file or directory to scan (optional; defaults to the current directory)
- `--format <text|json>` - output format (default `json`)
- `--with-range` - include per-test source range information (line spans)

```bash
# List tests under a directory as JSON with source ranges
grpctestify list tests/ --with-range
```

## Grpcurl

Generate an equivalent `grpcurl` invocation from an existing `.gctf` file. Useful
for reproducing a test call manually or in a shell script.

```bash
grpctestify grpcurl <FILE> [--doc-index <N>] [--format <text|json>]
```

Flags:

- `FILE` - `.gctf` file to convert (required)
- `--doc-index <N>` - document index for multi-document `.gctf` files (1-based)
- `--format <text|json>` - output format (default `text`)

```bash
# Print the grpcurl command for a test file
grpctestify grpcurl tests/user/get_user.gctf
```

## Gen

Generate a `.gctf` file from an external invocation. The source is selected by a
sub-subcommand; currently `grpcurl` is supported.

```bash
grpctestify gen [-o <OUTPUT>] grpcurl [-e|--execute] <grpcurl-args>...
```

Flags:

- `-o, --output <OUTPUT>` - write the generated `.gctf` to a file (stdout if omitted)
- `grpcurl <grpcurl-args>...` - the grpcurl arguments to translate (required;
  hyphen-prefixed flags are passed through verbatim)
- `-e, --execute` - run the grpcurl invocation and append the captured
  `RESPONSE`/`ERROR` section to the generated file

```bash
# Convert a grpcurl call into a .gctf file, executing it to capture the response
grpctestify gen -o get_user.gctf grpcurl -e -plaintext \
  -d '{"id":"1"}' localhost:4770 user.UserService/GetUser
```

## Examples

```bash
# Run a single test
grpctestify test.gctf

# Run a directory in parallel
grpctestify tests/ --parallel 4

# Run explicit command form
grpctestify run tests/

# Create JUnit report
grpctestify tests/ --log-format junit --log-output test-results.xml

# Stream JSON events for integrations
grpctestify tests/ --stream

# Use include/exclude filtering
grpctestify tests/ --exclude "tests/legacy/**" --tags smoke --skip-tags flaky

# Validate files
grpctestify check tests/**/*.gctf

# Reflect one method signature
grpctestify reflect user.UserService/GetUser --address localhost:50051

# Format files in-place
grpctestify fmt -w .

# Check formatting (non-zero exit if changes are needed)
grpctestify fmt .

# Reflect all methods
grpctestify reflect --list-methods --address localhost:50051

# Health check
grpctestify health localhost:50051 --service my.Service
```

## Fmt behavior

- `grpctestify fmt <files...>` works as a formatting check and exits with code `1` if any file needs reformatting.
- `grpctestify fmt -w <files...>` rewrites files in place.
- Safe optimizer rewrites are applied by default.
- For CI, run both `fmt` and `check`.

### What it changes, and what it leaves alone

Layout is the formatter's to decide. What you wrote is not.

Normalized:

- Indentation, one blank line between sections, trailing newline, CRLF to LF.
- Preamble section order (`META` → `BENCH` → `DATASET` → `ADDRESS` → `ENDPOINT` → `TLS` → `PROTO` → `OPTIONS`);
  body sections keep their order.
- Key order in `OPTIONS` and other key-value sections (order carries no meaning there). JSON object key order
  is **not** touched.
- JSON5 syntax to canonical JSON: `'single'` quotes become `"double"`, unquoted keys get quoted, trailing
  commas go.
- `#` comments to `//` inside JSON bodies. `META` and `DATASET` are YAML, where `#` is the comment marker, so
  they are left verbatim.
- Digit grouping on plain integers: `1000000` becomes `1_000_000`. A redundant fraction shortens but never
  disappears: `1.000000` becomes `1.0`, never `1` — that would retype a float as an integer.

Left exactly as authored:

- Comments — their text and the line they sit on. `"a": 1, // note` keeps the comment on that line, and
  `// 1000` stays `// 1000`.
- String contents. `"units": "1000000"` is data, not a literal.
- Numeric notation that isn't a plain integer: `0xFF`, `1e3`, `Infinity`, `NaN`, and any digit run that is
  part of a larger token such as a UUID (`00000000-0000-0000-0000-000000000000`).
- Duplicate JSON keys — both are kept, so `check` can report them rather than `fmt` silently deleting one.

`fmt` is idempotent: `fmt(fmt(x)) == fmt(x)` for every input.

## See Also

- [Test File Format](./test-files)
- [Installation](../../getting-started/installation)
