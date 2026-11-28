# Output Forms

`run`'s live console output and its file-based reports (`--log-format`) are
independent — you can watch dots on the terminal while writing a JUnit XML
file at the same time. This page covers the live/console/streaming forms;
see [Report Formats](./report-formats) for the file-based ones.

## Console progress (`--progress`)

```bash
grpctestify tests/ --progress dots      # one glyph (✓/✗/○) per test, default in a non-verbose run
grpctestify tests/ --progress verbose   # per-test detail, grouped by file, assertions shown
grpctestify tests/ --progress none      # silent — only the final summary
grpctestify tests/ --progress auto      # dots normally, verbose if -v/--verbose is set (default)
```

`bar` is accepted as an alias for `dots`. `-v`/`--verbose` alone (without an
explicit `--progress`) switches `auto` to verbose.

- **Dots**: a live `✓`/`✗`/`○` per test as it finishes, then the summary.
- **Verbose**: file = suite, assertions grouped by endpoint (`↳`), expected/
  actual and the real response shown inline for a failing assertion.
- **None (silent)**: no per-test output at all — just the final pass/fail
  summary line and exit code. Useful in CI logs where per-test noise isn't
  wanted but the run still needs to fail the build on a non-zero exit.

## Streaming NDJSON

```bash
grpctestify tests/ --stream
```

Emits one JSON object per line to stdout — for an IDE or CI system that wants
to react to progress as it happens instead of parsing a file after the run
finishes. Every event includes `"format":"grpctestify-report"` and
`"schema_version":1`. Event names and payloads use snake_case fields:

```jsonc
{"format":"grpctestify-report","schema_version":1,"event":"suite_start","test_count":12,"timestamp":"..."}
{"format":"grpctestify-report","schema_version":1,"event":"test_start","test_id":"users.Get.gctf","timestamp":"..."}
{"format":"grpctestify-report","schema_version":1,"event":"test_fail","test_id":"users.List.gctf","test":{"id":"users.List.gctf","name":"users.List.gctf","family":"gctf","outcome":"failed","failure_kind":"assertion_failure","duration_ms":42,"call_duration_ms":5,"error_message":"1 assertion failed","metadata":{},"steps":[],"assertion_diagnostics":[{"line":5,"expression":".total == 3","passed":false,"expected":"3","actual":"2"}],"captured_exchange":null,"retried":false,"document_durations_ms":[],"row_params":[],"config_summary":{}},"timestamp":"..."}
{"format":"grpctestify-report","schema_version":1,"event":"suite_end","summary":{"total":12,"passed":11,"failed":1,"skipped":0,"duration_ms":812},"timestamp":"..."}
```

`test_pass`, `test_fail`, and `test_skip` completion events contain `test_id`
and a `test` object with the same per-test fields as JSON/YAML. Optional values
such as `call_duration_ms`, `error_message`, and `captured_exchange` are `null`
when unavailable; collection fields are present even when empty. `test_start`
and its completion event share the same `test_id`. `suite_end.summary` uses
the same count and duration fields as the file reports. Timestamps are
generated per event; an empty run emits `suite_end` without test lifecycle
events.

See [Report Formats](./report-formats#machine-readable-schema-version-1) for
the shared fields and schema evolution policy.

## Exit codes

Every form agrees on the same convention: `0` if every test passed, `1` if
any test failed (or the test set was empty — see [Notes](./report-formats#notes)).
`--stream`/`--progress none` change what's printed, not the exit code.

## NO_COLOR

All styled console output (icons, pass/fail colors, dim secondary text)
respects [`NO_COLOR`](https://no-color.org/) — set it to disable ANSI color
regardless of TTY detection. Streaming NDJSON and file-based report formats
never contain ANSI codes to begin with.
