# HTTP files (`.httf`)

`grpctestify` runs three families of test file. A `.gctf` calls a gRPC method; a `.httf` makes an
HTTP request; a [`.apif`](./apif-files.md) may do both in one chain. Everything around the call is
the same in all three: the sections, the assertions, `EXTRACT`, chains, `DATASET`, `OPTIONS`, the
reporters and the workbench.

## What a file looks like

```httf
--- ADDRESS ---
https://api.example.com

--- ENDPOINT ---
POST /v1/users

--- REQUEST_HEADERS ---
authorization: Bearer {{TOKEN}}

--- REQUEST ---
{"name": "Ada"}

--- ASSERTS ---
@status() == 201
.name == "Ada"
```

## The call

`ENDPOINT` carries the method and the path — the same section a `.gctf` uses to say what is called:

```httf
--- ENDPOINT ---
POST /v1/users
```

- Any method is accepted, including one this tool has never heard of (`PROPFIND`, `PURGE`).
- A path is joined to `ADDRESS`; an absolute url is used as written and the address is not consulted.
- An address without a scheme is dialled over `http://`.
- `{{variables}}` are substituted in the path, so a step can call what an earlier step extracted.

A chain splits on `ENDPOINT`, as it does for gRPC, and a step without its own `ADDRESS` keeps the one
the chain started with:

```httf
--- ADDRESS ---
https://api.example.com

--- ENDPOINT ---
POST /v1/users

--- REQUEST ---
{"name": "Ada"}

--- EXTRACT ---
user = .id

--- ENDPOINT ---
GET /v1/users/{{user}}

--- ASSERTS ---
.name == "Ada"
```

## The body

`REQUEST` is sent as written. JSON is the common case; anything else is a body too:

```httf
--- ENDPOINT ---
POST /submit

--- REQUEST ---
name=Ada&age=36
```

The `content-type` is the one `REQUEST_HEADERS` names. When the file names none, it is inferred from
the body: JSON, form-encoded, XML, or `text/plain`. A file with no `REQUEST` section sends no body at
all, which is what most `GET`s and `DELETE`s want.

The body is UTF-8 text sent as written. To send multipart data, write its boundary framing in the
body and set the matching `content-type` header yourself. Binary request bodies are not supported.

## What must come back

The status is checked the way a `.gctf` checks one: in `ASSERTS`, beside everything else about the
answer. `RESPONSE` compares the body.

```httf
--- ENDPOINT ---
DELETE /v1/users/7

--- ASSERTS ---
@status() == 204
```

- A status assertion alone is a complete test — a `DELETE` that returns nothing has nothing else to
  compare.
- `RESPONSE` takes the same inline options a `.gctf` one does: `partial`, `tolerance`,
  `unordered_arrays`, `redact`.
- A response body that is not JSON is compared as the text it is.

`ASSERTS` reads the body, `@header("…")` reads the response headers and `@status()` reads the code:

```httf
--- ENDPOINT ---
GET /v1/users/7

--- ASSERTS ---
@status() == 200
@header("content-type") | test("application/json")
.name == "Ada"
```

There is no `ERROR` section here: an HTTP call that returns 404 or 500 is a response that arrived
with that status, so it is a `RESPONSE` for the body and `@status()` for the code. A status written
into the header — `--- RESPONSE 404 ---` — is not read, and `check` says where it belongs.

## What an HTTP file does not have

- `PROTO` — there are no descriptors to load.
- `TLS` — `https://` in the address is the transport security.
- `BENCH` — the load runner is gRPC-shaped today.

`OPTIONS` keeps `timeout`, `retry`, `retry_delay` and `no_retry`; `protocol` and `compression` belong
to the gRPC family. Retries work the way they do for gRPC, and out of one budget: `--retry`,
`OPTIONS.retry` and `#[retry(N)]` say how many further attempts a test gets, `retry_delay` how long
to wait between them, and `no_retry` outranks all three. A call whose answer never arrived is sent
again, and so is one whose `@status()` assertion failed against a `429`, `502`, `503` or `504`.
Nothing else is: a test that asked for `503` and failed a body check, or one that failed on the body
alone, has its answer already — dialling again would change nothing.

## Redirects

A `3xx` is the answer the server gave, so the test sees it: `@status() == 302` holds and
`@header("location")` reads where it points. A file that wants the page behind the redirect says so
in `OPTIONS`:

```httf
--- ENDPOINT ---
GET /old-path

--- OPTIONS ---
follow_redirects: true

--- ASSERTS ---
@status() == 200
@header(":url") | endswith("/new-path")
```

`follow_redirects` defaults to `false`; with it on, `@header(":url")` carries the address the call
landed on. Cookies are not stored between calls; send a `cookie` request header when a test needs
one.

## OpenAPI contract checks

Contract validation is opt-in. Set `OPTIONS.openapi` to a JSON or YAML file; a relative path is
resolved from the `.httf` file's directory:

```httf
--- OPTIONS ---
openapi: contracts/catalog.yaml
```

The supported contract version is OpenAPI 3.1.x. The runner matches the HTTP method and path,
validates scalar path, query, header, and cookie parameters, request bodies, response status, and
response bodies. Schema validation uses the OpenAPI 3.1 JSON Schema dialect. JSON Pointer `$ref`s
must resolve inside the selected document; remote and external-file references are rejected without
fetching. Array/object parameter serialization and OpenAPI versions other than 3.1.x are not
supported. A mismatch identifies its operation and parameter or JSON body path.

## HTTP event streams

Unary response handling remains the default. Opt into Server-Sent Events or newline-delimited JSON
with `OPTIONS.http_stream`; `timeout` supplies the required stream deadline, and
`stream_limit_bytes` bounds the response bytes retained:

```httf
--- OPTIONS ---
http_stream: sse
timeout: 10
stream_limit_bytes: 1048576

--- ASSERTS ---
.[0].event == "update"
.[0].data == "ready"
```

Use `http_stream: ndjson` for JSON records. Assertions see an ordered array: an SSE event has a
string `data` field and optional `event`, `id`, and `retry` fields; each NDJSON item is its parsed
JSON value. `RESPONSE` compares against that same array. Reaching the byte limit before the stream
ends fails the test instead of asserting against a partial response. Cancelling the test closes the
response body.

## Eventually checks

To wait for an eventually consistent read, set a total deadline and fixed poll interval in
milliseconds. The first request is immediate; after a failed `RESPONSE` or `ASSERTS` check, the runner
waits for the interval and repeats until a check passes or the total deadline expires:

```httf
--- OPTIONS ---
eventually_timeout_ms: 5000
eventually_interval_ms: 250

--- ENDPOINT ---
GET /v1/jobs/42

--- ASSERTS ---
.state == "complete"
```

The final failure keeps the last assertion diagnostic and adds the number of attempts and elapsed
time. A successful assertion record also reports those values. `GET` and `HEAD` are allowed by
default. Repeating another method requires `eventually_allow_unsafe: true`; this is an explicit
choice to repeat a potentially side-effecting request. Both timing values must be positive. This
policy is separate from `timeout` (the per-call deadline) and `retry` (whole-test retries); without
these options, HTTP calls run once as before.

## Running one

The same commands, without a flag to say which family:

```bash
grpctestify run api/                 # both families, in one run
grpctestify check api/users.httf
grpctestify fmt --write api/
grpctestify play --dir .             # the workbench opens both
```

## Running HTTP Client request files

The CLI also runs supported requests in `.http` and `.rest` files:

[Compatibility matrix and migration notes](./http-client-cli-compatibility.md) list the tested
runtime surface and explicit CLI exclusions.

```http
### list users
GET https://api.example.com/v1/users
Accept: application/json

### create user
POST https://api.example.com/v1/users
Content-Type: application/json

{"name":"Ada"}
```

Run a file directly or include it in a directory run:

```bash
grpctestify run api/users.http
grpctestify run api/
```

Each request is an independent result and requests in one file run in source order. A parse error
rejects that file before sending any of its requests; a transport failure is reported for its request
and does not prevent later requests from running. HTTP response statuses are reported as responses,
not treated as test assertions. `{{variables}}` resolve by precedence: selected environment and CLI
values, script globals, file declarations, then request-local values. Private values override public
values; higher-precedence values win. Unresolved placeholders prevent that request from being sent.
`{{$env.NAME}}` reads a process environment variable. `--data` is not supported for request files.

### HTTP request behavior

Request-file redirects are followed by default. Add `# @no-redirect` before a request to return the
redirect response instead. Received cookies are kept only for later requests in the same file run;
`# @no-cookie-jar` disables cookie-jar use for that request. Cookies are not persisted across file
invocations.

Set the request-line version with `HTTP/1.1`, `HTTP/2`, or `HTTP/2 (Prior Knowledge)`. `HTTP/2`
pins the HTTP version while leaving negotiation to Reqwest; cleartext HTTP/2 requires the
`Prior Knowledge` form. That form uses HTTP/2 without negotiating an HTTP/1.1 upgrade. Exact
negotiation parity with the IDE CLI is not claimed.

`# @timeout 600` sets the request timeout in seconds. Add `ms` or `m` for milliseconds or minutes,
for example `# @timeout 100 ms`. `# @connection-timeout 2 m` sets a separate connection timeout.
Response output can be redirected with `>> path` (create a uniquely suffixed file if it exists) or
`>>! path` (overwrite); relative paths resolve from the request file, and response bytes are written
without text conversion. Query components and form-urlencoded bodies are encoded by default;
`# @no-auto-encoding` sends them as written. `# @no-log` has no additional effect because CLI runs
do not persist request history.

Select public and private environment JSON files with `--env-file` and `--private-env-file`, and
choose an environment name with `--env`. For example:

```bash
grpctestify run api/users.http \
  --env-file http-client.env.json \
  --private-env-file http-client.private.env.json \
  --env dev
```

Public values can be supplied with repeatable `--variable NAME=VALUE`; private values use repeatable
`-P NAME=VALUE`. Private values override public values when names overlap. File declarations such as
`@host = localhost` are used only when no higher-precedence value exists. Use `--variable` for public
values because grpctestify reserves `-V` for its version flag.

The CLI evaluates pre-request and response scripts in a fresh JavaScript context for each hook.
Promise jobs are awaited with a one-second execution limit. The supported API is intentionally
small:

```http
< {% client.global.set("token", "abc"); %}
GET https://api.example.com/v1/users
Authorization: Bearer {{token}}
> {% client.log(response.status, response.body); %}
```

Scripts can also be loaded from files relative to the `.http`/`.rest` file:

```http
< scripts/auth.js
GET https://api.example.com/v1/users
> scripts/check-response.js
```

The CLI supports `client.global.set/get/clear/clearAll/isEmpty` for JSON-compatible values retained
through this file run, plus `client.variables.global.get/set`, `client.variables.file.get`,
`client.variables.environment.get`, and `client.variables.request.get/set`. The equivalent
`request.variables.get/set` and `request.environment.get` accessors are available in hooks.
`client.variables.get/set` remains an alias for the current request scope. Request-scope values do
not override file, global, or environment values during interpolation. The `client.global.headers`
API supports `set(name, value)` and `clear(name)`; `set(name, null)` also removes a header. Headers
set by a pre-request hook apply to that request and later HTTP requests in the file run; headers set
by a response hook apply to later requests.

`client.log(...)` writes to stderr. Response hooks can read `response.status`, `response.body`,
`response.headers`, and `response.contentType`. Header lookup supports case-insensitive
`response.headers.valueOf(name)` and `response.headers.valuesOf(name)`. The response is read-only.
For HTTP, the body is parsed JSON when valid and otherwise text. For gRPC, the status is the
numeric gRPC status code (zero on success), the body is the ordered array of response messages, and
headers are response metadata. External handler paths must be relative to the
request-file directory; absolute paths, `..` traversal, and symlinks resolving outside that
directory are rejected. A failing pre-request hook prevents its request from being sent; a failing
response hook marks that request failed, and later requests still run. `--dry-run` evaluates
pre-request hooks for interpolation but skips response hooks.

Hooks do not retain JavaScript lexical state between evaluations or support module imports. Response
stream, DOM, and cookie helper APIs are not exposed. Boa applies finite loop, VM stack, and recursion
limits. There is no heap-memory quota, so request-file scripts should be treated as trusted local
code, not as a sandbox for untrusted input.

gRPC requests use `GRPC ADDRESS/SERVICE/METHOD` followed by a JSON request message:

```http
### greeting
GRPC {{GRPC_ADDRESS}}/example.Greeter/SayHello
Authorization: Bearer {{TOKEN}}

{"name":"Ada"}
```

`--dry-run` validates the parsed request and placeholders without sending it.

### GraphQL and WebSocket requests

GraphQL blocks send the operation as an HTTP `POST` with a JSON body. Put an optional JSON variables
object after the operation; the CLI sends it in the `variables` field. An explicit `Content-Type`
header is kept, otherwise `application/json` is used. Response scripts read the returned JSON through
the usual `response` object:

```http
GRAPHQL https://api.example.com/graphql
Content-Type: application/json

query Greeting($name: String!) {
  greeting(name: $name)
}
{"name":"Ada"}
> {% client.test("greeting", () => {
  client.assert(response.body.data.greeting === "Hello Ada");
}); %}
```

This form sends `query` and, when present, `variables`; it does not add `operationName` or `extensions`
or batch operations.

WebSocket blocks connect to a `ws://` or `wss://` target and send each message as a text frame. `===`
sends the next client message immediately; `=== wait-for-server` first receives one server frame and
runs the response hook for that frame. The response hook can update a global variable for a later
message:

```http
WEBSOCKET wss://api.example.com/events
Content-Type: application/json

{"type":"subscribe"}
=== wait-for-server
{"type":"ack"}
> {% client.global.set("token", response.body.token); %}
===
{"type":"continue","token":"{{token}}"}
```

At a wait marker, text frames are exposed as parsed JSON when valid (otherwise as text); binary frames
are exposed as an array of byte values. Only marked waits read server frames. `# @connection-timeout`
limits the handshake, while `# @timeout` bounds the whole connection and message exchange; both use
the request-file timeout syntax above. The connection is closed after the listed messages. This is a
WebSocket message exchange, not a GraphQL-over-WebSocket subscription client.

One request without a file, the way `call` makes a gRPC one:

```bash
grpctestify call -e 'GET /v1/users' --address https://api.example.com -i
grpctestify call -e 'POST /v1/users' --address https://api.example.com \
  -H 'authorization: Bearer t0ken' -d '{"name": "Ada"}'
```

The body is printed whatever the status. `-f/--fail` makes a `4xx` or `5xx` exit non-zero (22, as
curl does); `-S/--show-error` says which status came back even when `-s` would otherwise keep quiet.
`-L/--location` follows redirects, `-i` prints the response headers before the body and
`-D/--dump-header` writes the status line and those headers to a file:

```bash
grpctestify call -e 'GET /old-path' --address https://api.example.com -L -D headers.txt
```

The flags that configure a gRPC dial — `--insecure`, `--plaintext`, `--tls-ca`, `--tls-cert`,
`--tls-key`, `--protocol` — are refused on an HTTP call rather than silently ignored.

In the workbench an HTTP file gets a method-and-path control where a `.gctf` gets the method picker,
its status badge reads `200 OK`, and `Copy as curl` writes the same call as a command line. A `curl`
command pasted into the import panel fills the request the same way a `grpcurl` one does.
