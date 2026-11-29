# Local MCP Server

Use the local MCP server to create, validate, and run grpctestify tests or make
direct gRPC and HTTP calls from an MCP client. It communicates over stdio; it
does not start or attach to the playground.

The MCP server is included in `grpctestify`. Configure it in an MCP-capable
client; installing grpctestify alone does not connect a client automatically.

## Start the server

Install `grpctestify`, then configure your MCP client with a local **stdio**
server entry. Client configuration formats differ, but the entry needs:

- **Command:** `grpctestify` (or its absolute path if the client cannot find it on `PATH`)
- **Arguments:** `["mcp"]`
- **Working directory:** the project directory the server may access

The equivalent shell command is:

```bash
grpctestify mcp
```

The command starts a child process that speaks MCP over stdin/stdout and stays
running while the client uses it. It does not open an MCP network listener or
start/attach to the playground. The process current directory becomes the
workspace; there is no `--workspace` or target-allowlist startup option.

File paths and TLS/proto inputs are resolved under the workspace. File-reading
tools accept `.gctf`, `.httf`, and `.apif` files.

The MCP transport is stdio; outbound HTTP/gRPC calls made by tools are a
separate network path. By default, only loopback targets are allowed. A
non-loopback target is denied, and resolved metadata or link-local addresses
are always prohibited. DNS results are checked before connecting.

## Available tools

| Tool | Input | Purpose |
| --- | --- | --- |
| `write_test` | `path`, `content` | Create a file in the workspace. It fails if the target already exists. |
| `validate_test` | `path` | Parse and validate a `.gctf`, `.httf`, or `.apif` file. |
| `format_test` | `path` | Return formatted content without changing the file. |
| `check_test` | `path` | Return diagnostics and test structure. |
| `run_test` | `path`; optional `address`; `timeout_seconds` (default `30`) | Run a test file. |
| `inspect_test` | `path` | Return parsed structure and diagnostics. |
| `explain_test` | `path` | Return the file's execution plan. |
| `http_call` | `url`, `method`; optional `headers`, `body`; `timeout_seconds` (default `30`) | Make one HTTP request. Headers default to an empty map; body is optional. |
| `grpc_call` | `address`, `service`, `method`, `requests`; optional `protocol` (default `grpc`), `authority`, `headers`, `timeout_seconds` (default `30`), `tls`, and schema inputs | Make a gRPC, gRPC-Web, or Connect call. Headers default to an empty map. |

The tools are exposed through MCP's `tools/list` and `tools/call` operations;
each tool publishes a typed input schema. Successful calls return structured
`{ "ok": true, "result": ... }` data; tool errors return
`{ "ok": false, "error": ... }`. A test that ran but failed its assertions is
still a successful tool call whose result has `status.passed: false`.

File paths must be workspace-relative and may not escape the workspace through
`..` or symlinks. File writes create new files only; existing files are never
replaced.

## gRPC schema and TLS inputs

`grpc_call` uses server reflection when no schema fields are supplied. Its
`requests` value is an ordered array of protobuf JSON messages. To work without
reflection, provide one of:

- `proto_files`: workspace-relative `.proto` paths, optionally with workspace-relative `import_paths`.
- `descriptor_set`: a workspace-relative `google.protobuf.FileDescriptorSet` file.
- `descriptor_set_base64`: an inline base64-encoded `google.protobuf.FileDescriptorSet`; it is not written to disk.

Do not provide both descriptor-set fields. Client-streaming and bidirectional
methods use the request array as their request stream.

TLS files are also workspace-relative. The optional `tls` object accepts `ca_cert`, `client_cert`,
`client_key`, `server_name`, and `insecure_skip_verify`.

HTTP headers and gRPC `headers` are supplied per call; include authorization
or other credentials explicitly. HTTP redirects are not followed. Values from
request headers whose names contain `authorization`, `cookie`, `token`, `secret`,
`password`, `credential`, or `api-key` are redacted if they appear in returned
HTTP or gRPC response fields.

## Limits and cancellation

Calls and test runs have deadlines; `timeout_seconds` defaults to 30 seconds.
MCP cancellation is honored for running test and call tools. A timeout or
cancellation can happen after a remote service has received a request, so the
remote outcome may be unknown.

Each serialized tool result is limited to 1 MiB. If it exceeds that limit, the
server replaces the result with a truncation response rather than returning a
partial payload.
