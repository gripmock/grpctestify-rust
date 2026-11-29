# Your First Test

Run one request against a gRPC service, check its response, then use the same
command in CI. This example uses the repository's Echo test server; for your
own service, change the address, method, request, and schema to match its API.

## Start the example service

From a checkout of this repository, start the test server in one terminal:

```bash
cargo run --features test-servers --bin test-server -- --port 50051
```

It listens on `127.0.0.1:50051` and exposes the `echo.EchoService` test service.
Leave it running while you follow the next steps. The test server is a
repository fixture, not part of the installed `grpctestify` binary.

## Validate and run the test

From the repository root, inspect `examples/grpc/unary.gctf`:

```gctf
--- ADDRESS ---
127.0.0.1:50051

--- ENDPOINT ---
echo.EchoService/SayHello

--- PROTO ---
files: echo.proto
import_paths: .

--- REQUEST ---
{
  "message": "Ada"
}

--- RESPONSE ---
{
  "message": "Hello, Ada!"
}
```

The `PROTO` paths resolve beside the test file to `examples/grpc/echo.proto`.
Validate it, then run it:

```bash
grpctestify check examples/grpc/unary.gctf
grpctestify run examples/grpc/unary.gctf
```

The test should pass with the response `Hello, Ada!`. A connection error means
the example server is not running at the address in the file. A schema error
usually means the `.proto` paths do not resolve from the test file.

## Run the check in CI

Once CI has started the service under test (or its mock dependency), run the
same test command and write a JUnit report:

```bash
grpctestify run tests/ --log-format junit --log-output test-results.xml
```

The test runner does not start the service. Configure your CI job to bring up
the endpoint before this step, and install a `grpctestify` version compatible
with the test files in the repository. For report options, see
[Output Forms](../reference/api/output-forms).

## Next steps

- [Choose a test scenario](../scenarios/)
- [Connect an MCP client](../features/mcp)
- Learn the [basic test-file concepts](basic-concepts)
- Look up [sections and syntax](../reference/sections/)
