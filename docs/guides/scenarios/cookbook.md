# Scenario Cookbook

These examples use test files in this repository. A test calls the service at
its `ADDRESS`; `grpctestify` does not start that service. Except for the local
Echo example below, replace the example endpoint and payload with a service
that implements the same contract. Some fixtures omit `ADDRESS`; set
`GRPCTESTIFY_ADDRESS` or add the section before running them.

## Expected errors and metadata

- `examples/error-handling/expected-error.gctf` demonstrates matching a gRPC
  status code and message. Its target must return that error; a successful
  response is a test failure. See the [ERROR reference](../reference/sections/error).
- `examples/basic/with-headers.gctf` sends request metadata and checks a
  response header. Replace its sample authorization value; it is not a real
  credential. See [REQUEST_HEADERS](../reference/sections/request-headers).

Both files can be syntax-checked with:

```bash
grpctestify check examples/error-handling/expected-error.gctf examples/basic/with-headers.gctf
```

## TLS, timeouts, and retries

`examples/advanced/tls.gctf` shows custom CA and client-certificate fields;
its `/path/to/...` values are placeholders. Replace them with valid files and
use a TLS-enabled target. A syntax check does not test a TLS handshake. The
[TLS guide](../features/tls) covers certificate setup and the
[TLS reference](../reference/sections/tls) lists supported keys.

`examples/advanced/options.gctf` shows a per-test timeout and retry policy.
Replace the method and payload with the target service's contract. Retries
apply to failed network calls, not a response that arrived and failed an
assertion. See [OPTIONS](../reference/sections/options) for precedence and
supported values.

Check these files before running them against a matching service:

```bash
grpctestify check examples/advanced/tls.gctf examples/advanced/options.gctf
```

## Streaming

The files in `examples/streaming/` show request and response message sequences.
Their endpoint names belong to the example chat service, not the repository's
Echo test server. Point them at a service with the same protobuf method shape,
or adapt the messages and method. The [Streaming guide](../features/streaming)
shows the four RPC shapes and how response messages are matched.

## Chained calls and datasets

`examples/multi-document/variable-chaining.gctf` demonstrates extracting a
cursor and using it in a later request. Its API and response data are
illustrative; the target must implement that pagination contract. See
[EXTRACT](../reference/sections/extract) and the
[multi-document test-file reference](../reference/api/test-files). The fixture
passes `check` with warnings about unused extractions and an unsubstituted
placeholder in `ASSERTS`; it is not a warning-free baseline.

`examples/advanced/dataset.gctf` expands one test per inline dataset row. To
run it, use a service that implements `user.UserService/GetUser`; for larger
external datasets, use `run --data` instead. See [DATASET](../reference/sections/dataset).

## HTTP and mixed-protocol flows

- For an HTTP endpoint, use `.httf` and follow the canonical
  [HTTP-files reference](../reference/http-files). It covers request bodies,
  status assertions, retries, and response checks; HTTP errors are responses,
  not gRPC `ERROR` sections.
- For a workflow that calls both gRPC and HTTP, use `.apif` and follow the
  [mixed-files reference](../reference/apif-files). Each step needs a
  reachable service for its transport.
- `.http` and `.rest` files support a subset of HTTP Client CLI syntax. See the
  [compatibility guide](../reference/http-client-cli-compatibility) for the
  supported features and exclusions.

Use [`grpctestify check`](../reference/api/command-line) before running a
scenario. Passing `check` validates the test file; it does not prove that the
target service, certificates, or expected response are available.
