# Choose a Test Scenario

Choose a format by the behavior you need to test. For runnable examples, see
the [Scenario Cookbook](cookbook).

| Testing goal | Format | Canonical guide or reference | Local example or test evidence |
| --- | --- | --- | --- |
| Call a gRPC method and compare its response | `.gctf` | [Your first test](../getting-started/first-test), [test-file reference](../reference/api/test-files) | `examples/grpc/unary.gctf`, `examples/grpc/echo.proto` |
| Assert selected response values or an expected gRPC error | `.gctf` | [Assertions](../reference/api/assertions), [ASSERTS](../reference/sections/asserts), [ERROR](../reference/sections/error) | `examples/assertions/response-with-asserts.gctf`, `examples/error-handling/expected-error.gctf` |
| Send request metadata or assert response headers | `.gctf` | [META](../reference/sections/meta), [REQUEST_HEADERS](../reference/sections/request-headers), [ATTRIBUTES](../reference/sections/attributes) | `examples/basic/with-headers.gctf` |
| Connect with TLS or client certificates | `.gctf` | [TLS and mTLS](../features/tls), [TLS section](../reference/sections/tls) | `examples/advanced/tls.gctf`; replace its placeholder certificate paths with valid files |
| Set per-test timeout and retry options | `.gctf` | [OPTIONS](../reference/sections/options), [CLI reference](../reference/api/command-line) | `examples/advanced/options.gctf`; retries apply to failed network calls, not assertion mismatches |
| Send or check client-, server-, or bidirectional-stream messages | `.gctf` | [Streaming](../features/streaming), [test-file reference](../reference/api/test-files) | `examples/streaming/` |
| Pass extracted values between ordered calls | Multi-document `.gctf` | [EXTRACT](../reference/sections/extract), [multi-document chains](../reference/api/test-files) | `examples/multi-document/variable-chaining.gctf` |
| Run a test for each dataset row | `.gctf` | [DATASET](../reference/sections/dataset), [data sources](../bench-sources) | `examples/advanced/dataset.gctf` |
| Call an HTTP endpoint and check status or body | `.httf` | [HTTP files](../reference/http-files) | `tests/fixtures/httf/minimal.httf`, `tests/httf_tests.rs` |
| Run a gRPC and HTTP workflow in ordered or parallel steps | `.apif` | [Mixed files](../reference/apif-files) | This page's example; `tests/fixtures/mutation/basic.apif` |
| Run an HTTP Client `.http` or `.rest` request file | `.http` or `.rest` | [HTTP files](../reference/http-files), [CLI compatibility](../reference/http-client-cli-compatibility) | `tests/fixtures/request-files/mixed-protocols.http`, `tests/request_file_cli_integration_tests.rs` |
