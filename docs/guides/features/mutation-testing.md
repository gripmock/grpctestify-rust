# Mutation testing

`grpctestify run --mutation <PATH>` first runs the selected suite normally. If
any baseline test fails or cannot run, mutation analysis stops without a score.
After a passing baseline, each generated mutant runs sequentially against the
same target configuration.

The initial operator set swaps comparison boundaries in `ASSERTS`:

| Original | Mutant |
| --- | --- |
| `==` | `!=` |
| `!=` | `==` |
| `>` | `>=` |
| `>=` | `>` |
| `<` | `<=` |
| `<=` | `<` |

These operators are available for GCTF, HTTF, and APIF assertions. Other
operators, boolean negation, and literal substitutions are not generated yet.
Mutants are transient; source documents are never rewritten. Each report row
includes the source path, 1-based line and column, and outcome.

The score is `killed / (killed + survived)`. Timed-out, invalid, and not-run
mutants are reported separately and excluded. A document with no supported
assertion mutation is called out. A dataset document is not run in mutation
mode; its mutants are reported as not run. `--data`, `--write`, `--dry-run`,
`--no-assert`, `--stream`, `--log-format`, and golden options cannot be
combined with `--mutation`.

Mutation mode executes tests against their configured target and may repeat
external side effects. Use an isolated or disposable target for suites that
change state.
