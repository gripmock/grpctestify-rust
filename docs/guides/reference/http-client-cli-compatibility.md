# HTTP Client CLI compatibility

`grpctestify run` supports a tested subset of the HTTP Client CLI **2026.3** runtime syntax in `.http`
and `.rest` files. This is a CLI compatibility target, not a claim of full parity with the IDE, its
editor, or every undocumented runtime behavior. The baseline was reviewed on 2026-11-22; see the
[request-file guide](./http-files.md) for syntax and examples.

## Compatibility matrix

| Area | Supported behavior or boundary | Conformance evidence |
| --- | --- | --- |
| File extensions and order | `.http` and `.rest` use the same parser. Requests in a file execute in source order; a parse error prevents that file's requests from running. | [Parser tests](https://github.com/gripmock/grpctestify-rust/blob/master/crates/apif-request-file/tests/parser.rs), [runner tests](https://github.com/gripmock/grpctestify-rust/blob/master/src/commands/run.rs) |
| Request syntax | `###` separators and names, comments, short-form GET, multiline URLs, headers, inline bodies, file-backed bodies, GraphQL blocks, and WebSocket blocks are parsed. Unsupported constructs produce diagnostics rather than being sent as a different request. | [Parser tests](https://github.com/gripmock/grpctestify-rust/blob/master/crates/apif-request-file/tests/parser.rs) |
| Environment and variables | `--env-file`, `--private-env-file`, `--env`, repeatable `--variable NAME=VALUE`, and repeatable `-P NAME=VALUE` are supported. Private values override public values; unresolved placeholders prevent sending. | [CLI argument tests](https://github.com/gripmock/grpctestify-rust/blob/master/tests/request_file_cli_args_tests.rs), [environment and variable runner tests](https://github.com/gripmock/grpctestify-rust/blob/master/src/commands/run.rs) |
| Dynamic variables | Documented UUID, timestamp, random, selected Faker, and seeded locale variables are supported in request fields; invalid names or arguments fail the request. | [Dynamic-variable tests](https://github.com/gripmock/grpctestify-rust/blob/master/src/commands/run.rs) |
| Request bodies | Inline, file-backed, form-urlencoded, and multipart file-part bodies are supported without converting binary body bytes to text. | [Body and multipart tests](https://github.com/gripmock/grpctestify-rust/blob/master/src/commands/run.rs) |
| HTTP directives and sessions | Redirect, cookie-jar, encoding, request timeout, connection timeout, and response-file directives are supported. Cookies are limited to one file invocation. HTTP/2 prior knowledge is available; exact negotiation parity with the IDE CLI is not claimed. | [Directive, redirect, and cookie tests](https://github.com/gripmock/grpctestify-rust/blob/master/src/commands/run.rs); negotiation boundary: [exclusions](#explicit-exclusions) |
| Scripts and response tests | Pre-request and response scripts, the documented variable scopes, `client.test`, and `client.assert` are supported with a one-second hook limit. A named-test failure fails its request and the CLI run. | [Script integration tests](https://github.com/gripmock/grpctestify-rust/blob/master/tests/request_file_scripts_tests.rs), [runner tests](https://github.com/gripmock/grpctestify-rust/blob/master/src/commands/run.rs), [report tests](https://github.com/gripmock/grpctestify-rust/blob/master/tests/request_file_reporting_tests.rs) |
| GraphQL | `GRAPHQL` sends an HTTP POST containing `query` and an optional JSON `variables` object; response scripts can inspect the response. | [GraphQL parser tests](https://github.com/gripmock/grpctestify-rust/blob/master/crates/apif-request-file/tests/parser.rs), [runner test](https://github.com/gripmock/grpctestify-rust/blob/master/src/commands/run.rs) |
| WebSocket | `WEBSOCKET` sends ordered text frames. `=== wait-for-server` receives a frame and runs response hooks before sending the next client message. Connection and request deadlines, cancellation, and assertion failures are covered. | [WebSocket parser tests](https://github.com/gripmock/grpctestify-rust/blob/master/crates/apif-request-file/tests/parser.rs), [runner tests](https://github.com/gripmock/grpctestify-rust/blob/master/src/commands/run.rs) |
| Reports | Parser, transport, script, and named response-test failures retain request identity in JSON and JUnit reports; failed requests produce a non-zero CLI exit. | [CLI reporting integration test](https://github.com/gripmock/grpctestify-rust/blob/master/tests/request_file_reporting_tests.rs) |
| CLI exclusions | IDE-only editing features, request-file `--data` expansion, OAuth 2.0, SSL client-certificate configuration, and undocumented HTTP/2 negotiation parity are not claimed. | [Explicit exclusions](#explicit-exclusions) |
| Native test files | `.httf` remains a separate format; this compatibility target does not change its `ASSERTS`, `RESPONSE`, or `ERROR` semantics. | [Native HTTP-file response reference](./http-files.md#what-must-come-back) |

## Migration notes

- Run `.http` and `.rest` files with `grpctestify run path/to/file.http` or include them in a
  directory run. Both extensions have the same behavior.
- Use `--variable NAME=VALUE` for public CLI values. This CLI reserves `-V` for its version flag;
  private values use `-P NAME=VALUE`.
- A request's HTTP status is response data, not an automatic test assertion. Use a response script
  and `client.test`/`client.assert` when the status or body should determine pass/fail.
- Redirects are followed by default. Add `# @no-redirect` when the redirect response itself is the expected result.
- Request-file cookies live only for the current file invocation. `# @no-cookie-jar` opts a request out.
- A parse error rejects the file before any request in it is sent. A transport or script failure is
  attached to its request; later requests continue.
- Request-file `--data` expansion is unsupported. Put variables in the request file or supply them
  with the request-file environment and variable options instead.

## Explicit exclusions

- The CLI does not implement IDE-only editing features such as completion, highlighting, refactoring,
  live templates, run configurations, request history, or interactive WebSocket controls.
- SSL client-certificate configuration and OAuth 2.0 are excluded from the documented HTTP Client
  CLI surface. Disabling certificate verification is not a substitute for client-certificate
  authentication.
- GraphQL support constructs one HTTP request from `query` and optional `variables`; it does not add
  `operationName` or `extensions`, batch operations, or implement GraphQL subscriptions.
- WebSocket support is a finite message exchange, not a GraphQL-over-WebSocket subscription client.
  It sends text frames and only reads server frames at explicit wait markers.
- JavaScript module imports, dynamic variables inside scripts, response-stream/DOM/cookie helper
  APIs, and a heap-memory quota are not provided. Request-file scripts are trusted local code, not a
  sandbox for untrusted input.
- Exact HTTP/2 negotiation parity with the IDE CLI is unverified. `# @no-log` has no additional
  effect because CLI runs do not persist request history.

## Compatibility decisions

The upstream reference has conflicting descriptions of public/private environment precedence. This
CLI follows the explicit environment-file example: private values override public values. The
decision is documented here and is not experimentally confirmed against the reference CLI.
