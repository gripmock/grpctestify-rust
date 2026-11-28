# Basic Concepts

Core rules for writing and running `.gctf` tests.

## What a test contains

```gctf
--- ADDRESS ---
localhost:4770

--- ENDPOINT ---
package.Service/Method

--- REQUEST ---
{
  "id": 1
}

--- ASSERTS ---
.id == 1
```

## Main sections

- `META` - file-level metadata (name, summary, tags, owner, links); if present, must be the first section
- `ADDRESS` - target host and port
- `ENDPOINT` - gRPC method in `package.Service/Method` format
- `REQUEST` - JSON payload (multiple allowed)
- `RESPONSE` - expected JSON payload (multiple allowed)
- `ERROR` - expected error payload
- `ASSERTS` - validation expressions
- `EXTRACT` - extract values for reuse and advanced checks
- `REQUEST_HEADERS` - request metadata
- `TLS` - TLS/mTLS parameters
- `PROTO` - descriptor/reflection configuration
- `OPTIONS` - per-test runtime overrides (`timeout`, `retry`, `retry_delay`, `no_retry`, `compression`)

Use [Section Reference](../reference/sections/) for exact syntax and section rules.

## Required rules

- `META` is optional, but only one is allowed and it must be first
- `ENDPOINT` is required
- At least one verification block is required: `RESPONSE`, `ERROR`, or `ASSERTS`
- `RESPONSE` and `ERROR` cannot be used in the same test file
- `ADDRESS` can be omitted if `GRPCTESTIFY_ADDRESS` is set

For streaming shapes, see the [streaming guide](../features/streaming). For
assertion syntax, extraction variables, response options, and runtime settings,
use the [assertion](../reference/api/assertions),
[section](../reference/sections/), and
[CLI](../reference/api/command-line) references.
