# Report Formats

`grpctestify` supports console output and file reports.

Use JSON for automation, JUnit for CI dashboards, and Allure for richer analytics.

## Console

```bash
grpctestify tests/
```

## JSON

```bash
grpctestify tests/ --log-format json --log-output results.json
```

## YAML

```bash
grpctestify tests/ --log-format yaml --log-output results.yaml
```

## Machine-readable schema (version 1)

JSON and YAML use the `grpctestify-report` format identifier and
`schema_version: 1`. Both contain:

- `summary`: `total`, `passed`, `failed`, `skipped`, and `duration_ms`
- `tests`: ordered per-test records with `id`, display `name`, `family`,
  `outcome` (`passed`, `failed`, or `skipped`), `failure_kind`
  (`assertion_failure`, `execution_error`, or `null`), `duration_ms`,
  `call_duration_ms`, `error_message`, `metadata`, `steps`,
  `assertion_diagnostics`, `captured_exchange`, `retried`,
  `document_durations_ms`, `row_params`, and `config_summary`
- `report_context`: `tool`, `version`, and `generated_at` (Unix timestamp)

Optional scalar details are serialized as `null`; metadata and configuration
summaries are objects, and detail collections remain present when empty.
`metadata` contains `name`, `summary`, `tags`, `owner`, and `links` when
populated. `config_summary` reports declared sections, dataset row count, TLS,
proto files, and chain steps when non-default.

Streaming NDJSON uses the same format identifier and schema version on every
event. Its start/completion/suite event names and payloads are documented under
[Streaming NDJSON](./output-forms#streaming-ndjson). Timestamps are generated
fields and are expected to differ between runs; result ordering and the
remaining serialized data are stable for equivalent input.

Consumers should check both `format` and `schema_version` rather than infer a
schema from incidental fields. Incompatible report changes increment the
version and require adapting parsers; the API-exchange golden v1 format is a
separate contract.

## JUnit

```bash
grpctestify tests/ --log-format junit --log-output results.xml
```

## Allure

```bash
grpctestify tests/ --log-format allure --log-output allure-results
```

Allure 3 is the only supported report generator. grpctestify writes one result
file per test and an `allurerc.mjs` configuration for categories and run
environment details; Allure 2 compatibility is not supported.

What's in `allure-results/`:

- `{uuid}-result.json` per test — status, timing, labels, per-assertion steps
  (expected/actual on failure), META (owner/tags/summary/links)
- `{uuid}-exchange-attachment.json` — the captured request/response headers,
  trailers, and body, attached to its test
- `{uuid}-container.json` per directory that has a `_setup`/
  `_teardown` fixture — links the fixture in as a before/after and the
  directory's ordinary tests as its children
- `allurerc.mjs` — Allure 3 Awesome categories and run environment details
- `executor.json` — populated automatically on GitHub Actions (or any CI
  setting the generic `CI`/`BUILD_URL`/`BUILD_NUMBER` variables)

Generate the report with the Allure 3 CLI, passing the generated configuration:

```bash
npx allure generate --config allure-results/allurerc.mjs allure-results
```

The generated report is named `grpctestify`. Allure 3's Awesome report uses
the configuration's defect categories and environment variables. A test that
only passed after a retry is flagged `flaky` in its status details.

Allure attachments and per-assertion detail are only populated when the
runner captures the exchange — this happens automatically whenever
`--log-format allure` is set (or force it for any format with
`--capture-exchange`; see [Notes](#notes)).

## HTML

Single self-contained file, no network access required to view it (no CDN,
no JS at all — every interaction is native `<details>`/checkbox CSS): a hero
verdict banner leads with the pass/fail glyph, labeled Passed/Failed/Skipped/
Duration counts, and a thin ratio bar; failed tests get a red left-accent
border and stay expanded (every assertion, tags, owner, and a collapsible
captured exchange); the full test list collapses behind a summary when the
whole run is green, so a clean report stays short. Slowest tests/assertions
live in a secondary collapsed "Performance" section. Monospace type and a
light/dark toggle in the corner (a checkbox-driven CSS switch, no JS) tie the
report's look to the CLI's own terminal output.

```bash
grpctestify tests/ --log-format html --log-output report.html
```

## Multiple formats at once

`--log-format` accepts a comma-separated list to write several reports from
one run. With more than one format, `--log-output` becomes a directory
holding one file per format (`junit.xml`, `html.html`, an `allure/`
subdirectory, etc.) instead of an exact file path:

```bash
grpctestify tests/ --log-format junit,html --log-output reports/
```

## Notes

- Use `--log-format` together with `--log-output` to write file reports
- If `--log-output` is omitted, run continues and report file is skipped with a warning
- Set the `NO_COLOR` environment variable to disable colorized console output (no dedicated CLI flag)
- Reports can be combined with `--stream` for live integrations
- The captured request/response exchange is buffered automatically for
  verbose console output and for any format that renders it (Allure/JSON/
  YAML/HTML/JUnit) once `--log-output` is set; force it for any other case
  with `--capture-exchange`

## Metadata in reports

Reports include metadata from the `META` section:

- **JUnit**: `<property>` elements for tags/owner/summary/links, display name from `META.name`
- **Allure**: labels for tags, owner, package/service/method trees; `description` from `META.summary`; `links` from `META.links`
- **HTML**: display name, tags, owner, summary, and links shown on each test's card; the source test
  ID is available as the display name's title
- **Console**: tags shown in error output
- **JSON / YAML**: `metadata` object in each test record

See [META](../sections/meta) and [Attributes](../sections/attributes) for details.

## Breaking changes and migration

The report outputs are format-specific projections of the shared report
semantics; they are not interchangeable schemas:

| Format | Contract change | Consumer action |
| --- | --- | --- |
| JSON / YAML | The report now has `format`, `schema_version`, `summary`, `tests`, and `report_context`; per-test records include structured metadata, steps, assertion diagnostics, exchange, and execution details. | Read the versioned envelope and check both `format` and `schema_version`. |
| Streaming NDJSON | Every lifecycle event now carries the format identifier and schema version; completion and suite-end events carry the shared test details and summary respectively. | Parse one JSON event per line, preserve lifecycle event handling, and check the version on every event. |
| JUnit | Testcases expose `test_id`, `family`, metadata, step and assertion properties, and captured exchange in `<system-out>`. Assertion failures use `<failure>`; execution errors use `<error>`. | Read `test_id` rather than deriving identity and handle both failure element types. |
| Allure | Results use stable `testCaseId` identity, native labels/steps/attachments, and a `failure_kind` label; captured exchanges are JSON attachments. | Keep consuming native Allure result files and use the `failure_kind` label instead of inferring the defect type from message text. |
| HTML | The self-contained report now uses a failure-focused summary, navigation, and expandable per-test details. | Treat HTML as a human-facing report, not a machine-readable schema. Consumers that scrape its markup must accommodate the redesigned page. |

JSON/YAML report documents and NDJSON test-completion events expose the full
per-test report model, including fields such as `call_duration_ms`, `retried`,
`document_durations_ms`, `row_params`, and `config_summary`. Other formats
project the details they support into their native structures: HTML shows call
timing, retries, document timing, and row parameters but not the full
configuration summary; JUnit includes a `retried` property but does not
separately expose call timing, document timing, row parameters, or the
configuration summary; Allure exposes row parameters and retry status (as
flaky when a retried test passes), but not the full configuration summary or
separate call/document timing fields. These format-specific omissions are not
changes to the JSON/YAML/NDJSON contract.

The report schema version applies only to JSON, YAML, and NDJSON reports. It
does not version the API-exchange golden format.

Consumers upgrading parsers should:

- **JUnit**: read the `test_id` testcase property instead of deriving identity
  from the display name or class name. Handle both `<failure>` (assertion
  failures) and `<error>` (execution errors); the `failure_kind` property
  explicitly distinguishes them. Metadata, step outcomes, and assertion
  diagnostics are available as testcase properties (`owner`, `summary`,
  `link`, `step.N.*`, and `assertion.N.*`). Captured exchange details are in
  `<system-out>`.
- **Allure**: keep using native result files, labels, steps, and attachments.
  Use the stable `testCaseId` for test identity, and the `failure_kind` label
  (`assertion_failure` or `execution_error`) rather than inferring the defect
  kind from the error message. Suite/behavior hierarchy remains represented by
  the `parentSuite`/`suite`/`subSuite` and `epic`/`feature`/`story` labels.
  Assertion details remain nested steps; captured exchange remains a JSON
  attachment with headers, trailers, ordered response messages, and its
  truncation flag.

These changes do not alter the API-exchange golden v1 format. See
[Machine-readable schema](#machine-readable-schema-version-1) for the JSON,
YAML, and NDJSON versioned contract.
