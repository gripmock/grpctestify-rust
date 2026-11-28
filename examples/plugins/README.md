# Plugin examples

These `.rhai` files demonstrate assertion plugins and test reporters. Copy the
scripts you want to use into a supported plugin directory, then call the
assertion plugins from your own tests or run the reporters with `grpctestify`.
The canonical guides cover [custom scripts](../../docs/guides/plugins/custom-scripts.md),
[reporters](../../docs/guides/plugins/reporters.md), the
[script standard library](../../docs/guides/plugins/stdlib.md), and
[installation and trust](../../docs/guides/plugins/installing.md).

| Script | Purpose |
| --- | --- |
| `validators.rhai`, `string_utils.rhai`, `luhn_valid.rhai`, `flexible_match.rhai` | Custom assertion functions and helper patterns |
| `stdlib_demo.rhai` | Script standard-library usage |
| `slow_test_alert.rhai`, `ndjson_metrics.rhai`, `failure_digest.rhai`, `test_shape_report.rhai` | Reporter hook examples |
| `combined_example.rhai` | One script used as both an assertion plugin and a reporter |
| `bench_chart_series.rhai` | Benchmark chart-series example |

The examples are source files, not installed plugins; place them in
`~/.grpctestify/plugins` or the project's `.grpctestify/plugins` directory to
load them.
